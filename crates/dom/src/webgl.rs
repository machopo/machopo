//! A canvas's WebGL context and what a page makes with it (Blink's
//! `WebGLRenderingContextBase` and `WebGLObject`s), over the `webgl` crate's data:
//! here is what they keep alive. OpenGL goes on using what is bound though a page let go
//! of it, so the context keeps that.

use std::cell::Cell;
use std::sync::Arc;
use std::time::Duration;

use elise::{
    External, Gc, GcObject, HeapVector, JsEdge, LocalExternal, Member, Persistent, WeakMember,
};
use gfx::Size;
use webgl::object::{
    Buffer, FenceSync, Framebuffer, Program, Query, Renderbuffer, Sampler, Shader, Texture,
    TransformFeedback, UniformLocation, VertexArray,
};
use webgl::{
    ActiveInfo, Created, Extension, Gpu, Loss, Presented, ShaderPrecision, WebGlPictureId,
    WebGlVersion,
};

use crate::{
    CanvasHost, Cx, DomString, Event, EventTargetImpl, NativeAction, Node, NodeId, NodeRef, sites,
};

/// A canvas's WebGL context (Blink's `WebGLRenderingContext` and `WebGL2RenderingContext`).
#[derive(GcObject)]
pub struct WebGlRenderingContext {
    /// Its canvas (`canvas`), which keeps it: an element, or else the next.
    html_canvas: Member<Node>,
    offscreen_canvas: Member<EventTargetImpl>,
    /// Which is its interface.
    version: External<WebGlVersion>,
    /// Taken and put back (a move, no borrow).
    context: External<Cell<Option<Box<webgl::Context>>>>,
    /// It has called something in this task, which is sent at its end.
    is_used: Cell<bool>,
    /// It has drawn since it was last shown.
    has_drawn: Cell<bool>,
    // What is bound, by `WebGlBinding`.
    array_buffer: Member<WebGlObject>,
    copy_read_buffer: Member<WebGlObject>,
    copy_write_buffer: Member<WebGlObject>,
    draw_framebuffer: Member<WebGlObject>,
    pixel_pack_buffer: Member<WebGlObject>,
    pixel_unpack_buffer: Member<WebGlObject>,
    primitives_query: Member<WebGlObject>,
    program: Member<WebGlObject>,
    read_framebuffer: Member<WebGlObject>,
    renderbuffer: Member<WebGlObject>,
    samples_query: Member<WebGlObject>,
    /// None is the context's own.
    transform_feedback: Member<WebGlObject>,
    transform_feedback_buffer: Member<WebGlObject>,
    uniform_buffer: Member<WebGlObject>,
    /// The buffers that the context's own transform feedback writes to, each at its number.
    feedback_buffers: Member<HeapVector<WebGlPart>>,
    /// The buffers that uniforms are read from, each at its number.
    uniform_buffers: Member<HeapVector<WebGlPart>>,
    /// The units with something bound in them, by their numbers, till the last that had.
    texture_units: Member<HeapVector<WebGlTextureUnit>>,
    /// None is `own_vertices`.
    vertex_array: Member<WebGlObject>,
    /// Those of `vertex_array`.
    vertices: Member<WebGlVertices>,
    own_vertices: Member<WebGlVertices>,
    /// What the page asked for by `getExtension`, one of each.
    extensions: Member<HeapVector<WebGlExtension>>,
    wrapper: JsEdge,
}

/// One of a DOM's contexts, as long as its page can reach it.
#[derive(GcObject)]
pub(crate) struct WebGlContextRef {
    context: WeakMember<WebGlRenderingContext>,
}

/// Which buffers vertices are read from: a context has them, and each vertex array.
#[derive(GcObject)]
pub struct WebGlVertices {
    element_array_buffer: Member<WebGlObject>,
    /// Each of a vertex' attributes, by its number.
    attributes: Member<HeapVector<WebGlVertexAttribute>>,
}

/// Where one of a vertex' attributes is read from.
#[derive(GcObject)]
pub struct WebGlVertexAttribute {
    buffer: Member<WebGlObject>,
    /// Whether what is there is to be read as parts of 1. ANGLE tells that only of whole
    /// numbers, for which alone it makes a difference.
    is_normalized: Cell<bool>,
}

/// What a unit for textures has, by [`WebGlUnitBinding`].
#[derive(GcObject)]
pub struct WebGlTextureUnit {
    flat: Member<WebGlObject>,
    cube: Member<WebGlObject>,
    volume: Member<WebGlObject>,
    layers: Member<WebGlObject>,
    sampler: Member<WebGlObject>,
}

/// What a page made with a context (Blink's `WebGLObject`).
#[derive(GcObject)]
pub struct WebGlObject {
    kind: External<WebGlObjectKind>,
    /// A program's shaders, by their kinds, what a framebuffer has, by its attachment
    /// points, or, of pixel local storage, by the planes' numbers, which are none of those,
    /// and a transform feedback's buffers, by their numbers. None till one was there.
    parts: Member<HeapVector<WebGlPart>>,
    /// A vertex array's.
    vertices: Member<WebGlVertices>,
    wrapper: JsEdge,
}

/// An object that another has, which it stays alive for.
#[derive(GcObject)]
pub struct WebGlPart {
    /// Where it has it, by OpenGL's number for that: one at each.
    at: u32,
    object: Member<WebGlObject>,
}

/// Which of the interfaces' it is, with what that has.
pub enum WebGlObjectKind {
    Buffer(Buffer),
    Framebuffer(Framebuffer),
    Program(Program),
    Query(Query),
    Renderbuffer(Renderbuffer),
    Sampler(Sampler),
    Shader(Shader),
    Sync(FenceSync),
    Texture(Texture),
    TransformFeedback(TransformFeedback),
    VertexArray(VertexArray),
}

/// What a page has beyond WebGL (Blink's `WebGLExtension`): its functions are of the context
/// that the page has it of.
#[derive(GcObject)]
pub struct WebGlExtension {
    context: Member<WebGlRenderingContext>,
    extension: External<Extension>,
    /// The context was lost since: it does nothing, also once there is another.
    is_lost: Cell<bool>,
    wrapper: JsEdge,
}

/// A `WebGLContextEvent`'s data.
#[derive(GcObject)]
pub struct WebGlContextEventData {
    /// Why there is no context, for the page's author.
    message: LocalExternal<DomString>,
}

/// Where a program has a uniform (Blink's `WebGLUniformLocation`): it keeps the program.
#[derive(GcObject)]
pub struct WebGlUniformLocation {
    program: Member<WebGlObject>,
    location: External<UniformLocation>,
    wrapper: JsEdge,
}

/// What an attribute or a uniform of a program is (Blink's `WebGLActiveInfo`).
#[derive(GcObject)]
pub struct WebGlActiveInfo {
    info: External<ActiveInfo>,
    wrapper: JsEdge,
}

/// Blink's `WebGLShaderPrecisionFormat`.
#[derive(GcObject)]
pub struct WebGlShaderPrecisionFormat {
    precision: External<ShaderPrecision>,
    wrapper: JsEdge,
}

/// Where a context has one object bound, which its calls are about.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WebGlBinding {
    ArrayBuffer,
    CopyReadBuffer,
    CopyWriteBuffer,
    ElementArrayBuffer,
    /// What it draws to, where none is the canvas.
    DrawFramebuffer,
    PixelPackBuffer,
    PixelUnpackBuffer,
    /// What counts the primitives that are written.
    PrimitivesQuery,
    /// What it draws with.
    Program,
    /// The same as what it draws to, but for WebGL 2.
    ReadFramebuffer,
    Renderbuffer,
    /// What tells whether something is seen of what is drawn.
    SamplesQuery,
    /// None is its own.
    TransformFeedback,
    TransformFeedbackBuffer,
    UniformBuffer,
}

/// Where a unit for textures has one object bound.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WebGlUnitBinding {
    /// A texture of a target each.
    Flat,
    Cube,
    Volume,
    Layers,
    /// What says how they are read, if they don't themselves.
    Sampler,
}

impl<'gc> Cx<'_, 'gc> {
    /// `canvas`'s WebGL context, if it has one.
    pub fn webgl_context(
        &self,
        canvas: impl Into<CanvasHost<'gc>>,
    ) -> Option<Gc<'gc, WebGlRenderingContext>> {
        match canvas.into() {
            CanvasHost::Html(canvas) => {
                let data = self.existing_element_data(canvas)?;
                data.webgl_context.get(self.gc)
            }
            CanvasHost::Offscreen(canvas) => self.offscreen_canvas_webgl(canvas).get(self.gc),
        }
    }

    /// `canvas`, which has no context, has one from now on.
    pub fn create_webgl_context(
        &self,
        canvas: impl Into<CanvasHost<'gc>>,
        context: webgl::Context,
    ) -> Gc<'gc, WebGlRenderingContext> {
        let canvas = canvas.into();
        let (html_canvas, offscreen_canvas) = match canvas {
            CanvasHost::Html(canvas) => (Some(canvas), None),
            CanvasHost::Offscreen(canvas) => (None, Some(canvas)),
        };
        let vertices = self.create_webgl_vertices(attributes_of_each(&context));
        let version = context.version();
        let context = self.gc.alloc_in(
            &sites::OTHER,
            WebGlRenderingContextInit {
                html_canvas,
                offscreen_canvas,
                version: External::new(version),
                context: External::new(Cell::new(Some(Box::new(context)))),
                is_used: Cell::new(false),
                has_drawn: Cell::new(false),
                array_buffer: None,
                copy_read_buffer: None,
                copy_write_buffer: None,
                draw_framebuffer: None,
                pixel_pack_buffer: None,
                pixel_unpack_buffer: None,
                primitives_query: None,
                program: None,
                read_framebuffer: None,
                renderbuffer: None,
                samples_query: None,
                transform_feedback: None,
                transform_feedback_buffer: None,
                uniform_buffer: None,
                feedback_buffers: Some(HeapVector::new(self.gc, 0)),
                uniform_buffers: Some(HeapVector::new(self.gc, 0)),
                texture_units: Some(HeapVector::new(self.gc, 1)),
                vertex_array: None,
                vertices: Some(vertices),
                own_vertices: Some(vertices),
                extensions: Some(HeapVector::new(self.gc, 1)),
                wrapper: (),
            },
        );
        match canvas {
            CanvasHost::Html(canvas) => {
                let data = self.element_data(canvas);
                data.webgl_context.set(self.gc, Some(context));
            }
            CanvasHost::Offscreen(canvas) => self.set_offscreen_canvas_webgl(canvas, context),
        }
        self.remember_webgl(context);
        // What it draws on shows with nothing on it, too: without alpha it is black.
        self.webgl_drew(context);
        context
    }

    /// `context` hears of news from now on.
    fn remember_webgl(&self, context: Gc<'gc, WebGlRenderingContext>) {
        let slot = &self.changes.webgl_contexts;
        let contexts = slot
            .take()
            .unwrap_or_else(|| Persistent::new(self.gc, HeapVector::new(self.gc, 1)));
        let all = contexts.get(self.gc);
        crate::intersection::prune(self, all, |one: Gc<'gc, WebGlContextRef>| {
            one.context.get(self.gc).is_some()
        });
        let one = WebGlContextRefInit {
            context: Some(context),
        };
        all.push(self.gc, self.gc.alloc_in(&sites::OTHER, one));
        slot.set(Some(contexts));
    }

    /// There is `gpu` for `context`, which was lost, made as `created` says: it is as new
    /// from now on, though the page has the same.
    pub fn restore_webgl(
        &self,
        context: Gc<'gc, WebGlRenderingContext>,
        gpu: Box<dyn Gpu>,
        created: Created,
    ) {
        let size = self.canvas_host_size(self.webgl_canvas(context));
        let count = self.with_webgl(context, |data| {
            data.restore(gpu, created, size);
            attributes_of_each(data)
        });
        let vertices = self.create_webgl_vertices(count);
        let its = context.into_ref();
        let others = [
            &its.draw_framebuffer,
            &its.primitives_query,
            &its.program,
            &its.read_framebuffer,
            &its.renderbuffer,
            &its.samples_query,
            &its.transform_feedback,
            &its.vertex_array,
        ];
        for bound in webgl_buffers(context).into_iter().chain(others) {
            bound.set(self.gc, None);
        }
        // None of the others is bound any more.
        self.webgl_feedback_buffers(context).clear(self.gc);
        self.webgl_uniform_buffers(context).clear(self.gc);
        its.vertices.set(self.gc, Some(vertices));
        its.own_vertices.set(self.gc, Some(vertices));
        self.webgl_texture_units(context).clear(self.gc);
        self.lose_webgl_extensions(context);
        self.webgl_drew(context);
    }

    /// The page has none of `context`'s extensions any more, but the one that lost it.
    fn lose_webgl_extensions(&self, context: Gc<'gc, WebGlRenderingContext>) {
        let its = self.webgl_extensions(context);
        for index in (0..its.len()).rev() {
            let one = its.get(self.gc, index);
            let stays = |one| self.webgl_extension_kind(one) == Extension::WebglLoseContext;
            if let Some(one) = one.filter(|one| !stays(*one)) {
                one.is_lost.set(true);
                its.remove(self.gc, index);
            }
        }
    }

    /// `context` was just found to be lost: its page is told in a task of its own, and shows
    /// nothing of it any more.
    fn webgl_lost(&self, context: Gc<'gc, WebGlRenderingContext>, loss: Loss) {
        if loss == Loss::TooMany {
            let text = "There are too many WebGL contexts: the one not used for longest is lost.";
            self.warn_console(self.webgl_document(context), text.to_owned());
        }
        self.queue_webgl_lost_task(self.webgl_canvas(context));
        self.webgl_drew(context);
    }

    fn live_webgl_contexts(&self) -> Vec<Gc<'gc, WebGlRenderingContext>> {
        let slot = &self.changes.webgl_contexts;
        let Some(contexts) = slot.take() else {
            return Vec::new();
        };
        let all = contexts.get(self.gc);
        slot.set(Some(contexts));
        let of = |index| all.get(self.gc, index)?.context.get(self.gc);
        (0..all.len()).filter_map(of).collect()
    }

    /// Whoever draws for the DOM's WebGL contexts has news of some: one may be lost, or there
    /// may be room for another in its place.
    pub fn webgl_news(&self) {
        for context in self.live_webgl_contexts() {
            let time = self.with_webgl(context, |data| {
                data.is_lost_now();
                data.has_room()
            });
            self.restore_webgl_after(context, time);
        }
    }

    /// Another is tried in place of `context` after `time`, if there is one to wait
    /// ([`NativeAction::RestoreWebGl`]).
    pub fn restore_webgl_after(
        &self,
        context: Gc<'gc, WebGlRenderingContext>,
        time: Option<Duration>,
    ) {
        if let Some(time) = time {
            let time = time.as_secs_f64() * 1000.0;
            let action = NativeAction::RestoreWebGl;
            match self.webgl_canvas(context) {
                CanvasHost::Html(canvas) => self.add_native_timer(canvas, action, 0, time, None),
                CanvasHost::Offscreen(canvas) => {
                    if let Some(context) = self.offscreen_canvas_execution_context(canvas) {
                        self.add_target_timer(context, canvas, action, time);
                    }
                }
            }
        }
    }

    /// `event` is a `WebGLContextEvent` that says `message`.
    pub fn set_webgl_context_event_data(&self, event: Gc<'gc, Event>, message: DomString) {
        let data = WebGlContextEventDataInit {
            message: LocalExternal::new(message),
        };
        let data = self.gc.alloc_in(&sites::OTHER, data);
        event.data.set(self.gc, Some(data.erase()));
    }

    /// What `event` says, if it is a `WebGLContextEvent`.
    pub fn webgl_context_event_message(&self, event: Gc<'gc, Event>) -> Option<&'gc DomString> {
        let data = event.data.get(self.gc)?;
        let data = data.downcast::<WebGlContextEventData>()?;
        Some(data.into_ref().message.get())
    }

    /// The canvas of `context` may be of another size: with nothing on it, if it is.
    pub(crate) fn resize_webgl(&self, context: Gc<'gc, WebGlRenderingContext>) {
        let size = self.canvas_host_size(self.webgl_canvas(context));
        if self.with_webgl(context, |data| data.resize(size)) {
            self.webgl_drew(context);
        }
    }

    /// `context` has something to show that it hadn't: the next frame does, if its canvas
    /// is in it.
    pub fn webgl_drew(&self, context: Gc<'gc, WebGlRenderingContext>) {
        if context.has_drawn.replace(true) {
            return;
        }
        match self.webgl_canvas(context) {
            CanvasHost::Html(canvas) => self.record_canvas_draw(canvas),
            CanvasHost::Offscreen(canvas) => self.mark_offscreen_placeholder_dirty(canvas),
        }
    }

    /// What the page's frame shows of the context of `canvas` from now on, if that is
    /// something else than before: a picture and its size, or nothing once it is lost.
    pub fn show_webgl(&self, canvas: NodeRef<'gc>) -> Option<Option<(WebGlPictureId, Size)>> {
        let context = self.webgl_context(canvas)?;
        let has_drawn = context.has_drawn.replace(false);
        has_drawn.then(|| self.with_webgl(context, |data| Some((data.show()?, data.size()))))
    }

    /// What the `<canvas>` that `canvas` draws on shows of its context from now on: nothing
    /// once it is lost.
    pub fn present_webgl(&self, canvas: Gc<'gc, EventTargetImpl>) -> Option<Arc<dyn Presented>> {
        let context = self.webgl_context(canvas)?;
        let has_drawn = context.has_drawn.replace(false);
        self.with_webgl(context, |data| data.present(has_drawn))
    }

    /// Whether the GPU has so much yet to draw for one of the DOM's contexts that who draws
    /// is to skip a frame.
    pub fn is_webgl_behind(&self) -> bool {
        let mut contexts = self.live_webgl_contexts().into_iter();
        contexts.any(|context| self.with_webgl(context, |data| data.is_behind()))
    }

    pub fn webgl_version(&self, context: Gc<'gc, WebGlRenderingContext>) -> WebGlVersion {
        *context.into_ref().version.get()
    }

    pub fn webgl_canvas(&self, context: Gc<'gc, WebGlRenderingContext>) -> CanvasHost<'gc> {
        if let Some(canvas) = context.html_canvas.get(self.gc) {
            return CanvasHost::Html(canvas);
        }
        let canvas = context.offscreen_canvas.get(self.gc);
        CanvasHost::Offscreen(canvas.expect("a context's canvas"))
    }

    /// The document that `context` is in: none in a worker.
    pub fn webgl_document(&self, context: Gc<'gc, WebGlRenderingContext>) -> Option<NodeId> {
        self.canvas_host_document(self.webgl_canvas(context))
    }

    /// `f` on `context`'s data (taken out and put back). What it has to send goes at the
    /// end of the task ([`Cx::end_webgl_task`]). If it finds out that the context is
    /// lost, the page will hear of it.
    ///
    /// # Panics
    ///
    /// If `f` asks for the same context's data.
    pub fn with_webgl<R>(
        &self,
        context: Gc<'gc, WebGlRenderingContext>,
        f: impl FnOnce(&mut webgl::Context) -> R,
    ) -> R {
        if !context.is_used.replace(true) {
            let slot = &self.changes.used_webgl;
            let used = slot
                .take()
                .unwrap_or_else(|| Persistent::new(self.gc, HeapVector::new(self.gc, 1)));
            used.get(self.gc).push(self.gc, context);
            slot.set(Some(used));
        }
        let cell = context.into_ref().context.get();
        let mut data = cell.take().expect("a context's data, not taken already");
        let result = f(&mut data);
        let loss = data.take_loss();
        cell.set(Some(data));
        if let Some(loss) = loss {
            self.webgl_lost(context, loss);
        }
        result
    }

    /// What the task had WebGL contexts do till now goes to the GPU process. It goes on, and
    /// may yet show what they drew.
    pub fn send_webgl_commands(&self) {
        let Some(used) = self.changes.used_webgl.take() else {
            return;
        };
        let contexts = used.get(self.gc);
        for index in 0..contexts.len() {
            if let Some(context) = contexts.get(self.gc, index) {
                self.with_webgl(context, webgl::Context::send);
            }
        }
        self.changes.used_webgl.set(Some(used));
    }

    /// At the end of a task: what it had WebGL contexts do goes to the GPU process, which has
    /// the GPU begin with it, and the next may hear of what that did.
    pub fn end_webgl_task(&self) {
        let Some(used) = self.changes.used_webgl.take() else {
            return;
        };
        let used = used.get(self.gc);
        for index in 0..used.len() {
            if let Some(context) = used.get(self.gc, index) {
                self.with_webgl(context, webgl::Context::end_task);
                context.is_used.set(false);
            }
        }
    }

    pub fn create_webgl_object(&self, kind: WebGlObjectKind) -> Gc<'gc, WebGlObject> {
        self.create_webgl_object_with(kind, None)
    }

    /// A vertex array of `context`'s, which reads from no buffer yet.
    pub fn create_webgl_vertex_array(
        &self,
        context: Option<Gc<'gc, WebGlRenderingContext>>,
        array: VertexArray,
    ) -> Gc<'gc, WebGlObject> {
        let count = context.map_or(0, |context| self.webgl_attributes(context).len());
        let vertices = self.create_webgl_vertices(count);
        self.create_webgl_object_with(WebGlObjectKind::VertexArray(array), Some(vertices))
    }

    fn create_webgl_object_with(
        &self,
        kind: WebGlObjectKind,
        vertices: Option<Gc<'gc, WebGlVertices>>,
    ) -> Gc<'gc, WebGlObject> {
        self.gc.alloc_in(
            &sites::OTHER,
            WebGlObjectInit {
                kind: External::new(kind),
                parts: None,
                vertices,
                wrapper: (),
            },
        )
    }

    fn create_webgl_vertices(&self, attributes_of_each: usize) -> Gc<'gc, WebGlVertices> {
        let attributes = HeapVector::new(self.gc, attributes_of_each);
        for _ in 0..attributes_of_each {
            let attribute = WebGlVertexAttributeInit {
                buffer: None,
                is_normalized: Cell::new(false),
            };
            attributes.push(self.gc, self.gc.alloc_in(&sites::OTHER, attribute));
        }
        let vertices = WebGlVerticesInit {
            element_array_buffer: None,
            attributes: Some(attributes),
        };
        self.gc.alloc_in(&sites::OTHER, vertices)
    }

    /// What `context` has for a page that turned `extension` on: the same each time.
    pub fn webgl_extension(
        &self,
        context: Gc<'gc, WebGlRenderingContext>,
        extension: Extension,
    ) -> Gc<'gc, WebGlExtension> {
        let its = self.webgl_extensions(context);
        let of_each = (0..its.len()).filter_map(|index| its.get(self.gc, index));
        let mut one = of_each.filter(|one| self.webgl_extension_kind(*one) == extension);
        one.next().unwrap_or_else(|| {
            let one = WebGlExtensionInit {
                context: Some(context),
                extension: External::new(extension),
                is_lost: Cell::new(false),
                wrapper: (),
            };
            let one = self.gc.alloc_in(&sites::OTHER, one);
            its.push(self.gc, one);
            one
        })
    }

    fn webgl_extensions(
        &self,
        context: Gc<'gc, WebGlRenderingContext>,
    ) -> Gc<'gc, HeapVector<WebGlExtension>> {
        let its = context.extensions.get(self.gc);
        its.expect("a context's extensions")
    }

    pub fn webgl_extension_kind(&self, extension: Gc<'gc, WebGlExtension>) -> Extension {
        *extension.into_ref().extension.get()
    }

    /// The context that a page has `extension` of: none if that was lost since.
    pub fn webgl_extension_context(
        &self,
        extension: Gc<'gc, WebGlExtension>,
    ) -> Option<Gc<'gc, WebGlRenderingContext>> {
        let context = extension.context.get(self.gc);
        context.filter(|_| !extension.is_lost.get())
    }

    pub fn webgl_object_kind(&self, object: Gc<'gc, WebGlObject>) -> &'gc WebGlObjectKind {
        object.into_ref().kind.get()
    }

    /// What `context` has bound there.
    pub fn webgl_bound(
        &self,
        context: Gc<'gc, WebGlRenderingContext>,
        at: WebGlBinding,
    ) -> Option<Gc<'gc, WebGlObject>> {
        self.webgl_binding(context, at).get(self.gc)
    }

    pub fn set_webgl_bound(
        &self,
        context: Gc<'gc, WebGlRenderingContext>,
        at: WebGlBinding,
        object: Option<Gc<'gc, WebGlObject>>,
    ) {
        self.webgl_binding(context, at).set(self.gc, object);
    }

    /// The vertex array that `context` has bound: none if its own.
    pub fn webgl_vertex_array(
        &self,
        context: Gc<'gc, WebGlRenderingContext>,
    ) -> Option<Gc<'gc, WebGlObject>> {
        context.vertex_array.get(self.gc)
    }

    /// `context` reads vertices as `array` has them from now on, or as its own, if none.
    pub fn set_webgl_vertex_array(
        &self,
        context: Gc<'gc, WebGlRenderingContext>,
        array: Option<Gc<'gc, WebGlObject>>,
    ) {
        let vertices = match array {
            Some(array) => array.vertices.get(self.gc),
            None => context.own_vertices.get(self.gc),
        };
        context.vertex_array.set(self.gc, array);
        context.vertices.set(self.gc, vertices);
    }

    fn webgl_vertices(&self, context: Gc<'gc, WebGlRenderingContext>) -> Gc<'gc, WebGlVertices> {
        let vertices = context.vertices.get(self.gc);
        vertices.expect("a context's vertices")
    }

    fn webgl_binding(
        &self,
        context: Gc<'gc, WebGlRenderingContext>,
        at: WebGlBinding,
    ) -> &'gc Member<WebGlObject> {
        let its = context.into_ref();
        match at {
            WebGlBinding::ArrayBuffer => &its.array_buffer,
            WebGlBinding::CopyReadBuffer => &its.copy_read_buffer,
            WebGlBinding::CopyWriteBuffer => &its.copy_write_buffer,
            WebGlBinding::ElementArrayBuffer => {
                &self.webgl_vertices(context).into_ref().element_array_buffer
            }
            WebGlBinding::DrawFramebuffer => &its.draw_framebuffer,
            WebGlBinding::PixelPackBuffer => &its.pixel_pack_buffer,
            WebGlBinding::PixelUnpackBuffer => &its.pixel_unpack_buffer,
            WebGlBinding::PrimitivesQuery => &its.primitives_query,
            WebGlBinding::Program => &its.program,
            WebGlBinding::ReadFramebuffer => &its.read_framebuffer,
            WebGlBinding::Renderbuffer => &its.renderbuffer,
            WebGlBinding::SamplesQuery => &its.samples_query,
            WebGlBinding::TransformFeedback => &its.transform_feedback,
            WebGlBinding::TransformFeedbackBuffer => &its.transform_feedback_buffer,
            WebGlBinding::UniformBuffer => &its.uniform_buffer,
        }
    }

    /// The buffer that `context` reads the uniforms from that are bound as `index`.
    pub fn webgl_uniform_buffer(
        &self,
        context: Gc<'gc, WebGlRenderingContext>,
        index: u32,
    ) -> Option<Gc<'gc, WebGlObject>> {
        self.part_in(self.webgl_uniform_buffers(context), index)
    }

    /// `index` is one of those that `context` has: OpenGL's limit is what bounds it.
    pub fn set_webgl_uniform_buffer(
        &self,
        context: Gc<'gc, WebGlRenderingContext>,
        index: u32,
        buffer: Option<Gc<'gc, WebGlObject>>,
    ) {
        self.set_part_in(self.webgl_uniform_buffers(context), index, buffer);
    }

    /// The buffer that what is drawn is written to as `index`, by the transform feedback that
    /// `context` has bound.
    pub fn webgl_feedback_buffer(
        &self,
        context: Gc<'gc, WebGlRenderingContext>,
        index: u32,
    ) -> Option<Gc<'gc, WebGlObject>> {
        match context.transform_feedback.get(self.gc) {
            Some(feedback) => self.webgl_part(feedback, index),
            None => self.part_in(self.webgl_feedback_buffers(context), index),
        }
    }

    /// `index` is one of those that a transform feedback has: OpenGL's limit is what bounds
    /// it.
    pub fn set_webgl_feedback_buffer(
        &self,
        context: Gc<'gc, WebGlRenderingContext>,
        index: u32,
        buffer: Option<Gc<'gc, WebGlObject>>,
    ) {
        match context.transform_feedback.get(self.gc) {
            Some(feedback) => self.set_webgl_part(feedback, index, buffer),
            None => self.set_part_in(self.webgl_feedback_buffers(context), index, buffer),
        }
    }

    /// Those of the context's own transform feedback.
    fn webgl_feedback_buffers(
        &self,
        context: Gc<'gc, WebGlRenderingContext>,
    ) -> Gc<'gc, HeapVector<WebGlPart>> {
        let buffers = context.feedback_buffers.get(self.gc);
        buffers.expect("a context's feedback buffers")
    }

    fn webgl_uniform_buffers(
        &self,
        context: Gc<'gc, WebGlRenderingContext>,
    ) -> Gc<'gc, HeapVector<WebGlPart>> {
        let buffers = context.uniform_buffers.get(self.gc);
        buffers.expect("a context's uniform buffers")
    }

    /// What the unit `unit` of `context` has bound there.
    pub fn webgl_bound_in(
        &self,
        context: Gc<'gc, WebGlRenderingContext>,
        unit: usize,
        at: WebGlUnitBinding,
    ) -> Option<Gc<'gc, WebGlObject>> {
        let units = self.webgl_texture_units(context);
        let unit = (unit < units.len()).then(|| units.get(self.gc, unit))??;
        webgl_unit_binding(unit, at).get(self.gc)
    }

    /// `unit` is one of those that `context` has: OpenGL's limit is what bounds it.
    pub fn set_webgl_bound_in(
        &self,
        context: Gc<'gc, WebGlRenderingContext>,
        unit: usize,
        at: WebGlUnitBinding,
        object: Option<Gc<'gc, WebGlObject>>,
    ) {
        let units = self.webgl_texture_units(context);
        while units.len() <= unit {
            let empty = WebGlTextureUnitInit {
                flat: None,
                cube: None,
                volume: None,
                layers: None,
                sampler: None,
            };
            units.push(self.gc, self.gc.alloc_in(&sites::OTHER, empty));
        }
        if let Some(unit) = units.get(self.gc, unit) {
            webgl_unit_binding(unit, at).set(self.gc, object);
        }
    }

    fn webgl_texture_units(
        &self,
        context: Gc<'gc, WebGlRenderingContext>,
    ) -> Gc<'gc, HeapVector<WebGlTextureUnit>> {
        let units = context.texture_units.get(self.gc);
        units.expect("a context's texture units")
    }

    /// `context` reads a vertex' attribute `index` from `buffer`, as parts of 1 if
    /// `is_normalized`. Whether there is that attribute.
    pub fn set_webgl_attribute(
        &self,
        context: Gc<'gc, WebGlRenderingContext>,
        index: u32,
        buffer: Option<Gc<'gc, WebGlObject>>,
        is_normalized: bool,
    ) -> bool {
        let attribute = self.webgl_attribute(context, index);
        if let Some(attribute) = attribute {
            attribute.buffer.set(self.gc, buffer);
            attribute.is_normalized.set(is_normalized);
        }
        attribute.is_some()
    }

    /// The buffer that `context` reads a vertex' attribute `index` from.
    pub fn webgl_attribute_buffer(
        &self,
        context: Gc<'gc, WebGlRenderingContext>,
        index: u32,
    ) -> Option<Gc<'gc, WebGlObject>> {
        self.webgl_attribute(context, index)?.buffer.get(self.gc)
    }

    /// Whether `context` reads a vertex' attribute `index` as parts of 1.
    pub fn is_webgl_attribute_normalized(
        &self,
        context: Gc<'gc, WebGlRenderingContext>,
        index: u32,
    ) -> bool {
        let attribute = self.webgl_attribute(context, index);
        attribute.is_some_and(|attribute| attribute.is_normalized.get())
    }

    fn webgl_attribute(
        &self,
        context: Gc<'gc, WebGlRenderingContext>,
        index: u32,
    ) -> Option<Gc<'gc, WebGlVertexAttribute>> {
        let attributes = self.webgl_attributes(context);
        let index = usize::try_from(index).unwrap_or(usize::MAX);
        (index < attributes.len()).then(|| attributes.get(self.gc, index))?
    }

    /// `object` is deleted: `context` has it bound nowhere any more, and nor do the
    /// framebuffers have it that are bound, the vertex array or the transform feedback. Those
    /// that aren't keep it, as in OpenGL.
    pub fn unbind_webgl_object(
        &self,
        context: Gc<'gc, WebGlRenderingContext>,
        object: Gc<'gc, WebGlObject>,
    ) {
        let unbind = |from: &Member<WebGlObject>| {
            if from
                .get(self.gc)
                .is_some_and(|bound| Gc::ptr_eq(bound, object))
            {
                from.set(self.gc, None);
            }
        };
        match self.webgl_object_kind(object) {
            WebGlObjectKind::Buffer(_) => {
                webgl_buffers(context).into_iter().for_each(unbind);
                self.remove_from(self.webgl_uniform_buffers(context), object);
                let written = match context.transform_feedback.get(self.gc) {
                    Some(feedback) => feedback.parts.get(self.gc),
                    None => Some(self.webgl_feedback_buffers(context)),
                };
                if let Some(written) = written {
                    self.remove_from(written, object);
                }
                unbind(&self.webgl_vertices(context).element_array_buffer);
                let attributes = self.webgl_attributes(context);
                for index in 0..attributes.len() {
                    if let Some(attribute) = attributes.get(self.gc, index) {
                        unbind(&attribute.buffer);
                    }
                }
            }
            WebGlObjectKind::Framebuffer(_) => {
                unbind(&context.draw_framebuffer);
                unbind(&context.read_framebuffer);
            }
            WebGlObjectKind::Query(_) => {
                unbind(&context.primitives_query);
                unbind(&context.samples_query);
            }
            WebGlObjectKind::Renderbuffer(_) => {
                unbind(&context.renderbuffer);
                self.detach_webgl_object(context, object);
            }
            WebGlObjectKind::Sampler(_) | WebGlObjectKind::Texture(_) => {
                let units = self.webgl_texture_units(context);
                for index in 0..units.len() {
                    if let Some(unit) = units.get(self.gc, index) {
                        let unit = unit.into_ref();
                        let textures = [&unit.flat, &unit.cube, &unit.volume, &unit.layers];
                        textures.into_iter().for_each(unbind);
                        unbind(&unit.sampler);
                    }
                }
                self.detach_webgl_object(context, object);
            }
            WebGlObjectKind::TransformFeedback(_) => unbind(&context.transform_feedback),
            WebGlObjectKind::VertexArray(_) => {
                let bound = self.webgl_vertex_array(context);
                if bound.is_some_and(|bound| Gc::ptr_eq(bound, object)) {
                    self.set_webgl_vertex_array(context, None);
                }
            }
            // A deleted one stays where it is, and a fence is nowhere.
            WebGlObjectKind::Program(_) | WebGlObjectKind::Shader(_) | WebGlObjectKind::Sync(_) => {
            }
        }
    }

    /// The framebuffers that `context` has bound don't have `object` any more.
    fn detach_webgl_object(
        &self,
        context: Gc<'gc, WebGlRenderingContext>,
        object: Gc<'gc, WebGlObject>,
    ) {
        for bound in [&context.draw_framebuffer, &context.read_framebuffer] {
            let framebuffer = bound.get(self.gc);
            if let Some(parts) = framebuffer.and_then(|framebuffer| framebuffer.parts.get(self.gc))
            {
                self.remove_from(parts, object);
            }
        }
    }

    /// None of `parts` is `object` any more.
    fn remove_from(&self, parts: Gc<'gc, HeapVector<WebGlPart>>, object: Gc<'gc, WebGlObject>) {
        for index in (0..parts.len()).rev() {
            let part = parts.get(self.gc, index);
            let part = part.and_then(|part| part.object.get(self.gc));
            if part.is_some_and(|part| Gc::ptr_eq(part, object)) {
                parts.remove(self.gc, index);
            }
        }
    }

    fn webgl_attributes(
        &self,
        context: Gc<'gc, WebGlRenderingContext>,
    ) -> Gc<'gc, HeapVector<WebGlVertexAttribute>> {
        let attributes = self.webgl_vertices(context).attributes.get(self.gc);
        attributes.expect("a vertex' attributes")
    }

    /// What `object` has at `at`.
    pub fn webgl_part(
        &self,
        object: Gc<'gc, WebGlObject>,
        at: u32,
    ) -> Option<Gc<'gc, WebGlObject>> {
        self.part_in(object.parts.get(self.gc)?, at)
    }

    /// `object` has `part` at `at`, and nothing else there.
    pub fn set_webgl_part(
        &self,
        object: Gc<'gc, WebGlObject>,
        at: u32,
        part: Option<Gc<'gc, WebGlObject>>,
    ) {
        let parts = object.parts.get(self.gc).unwrap_or_else(|| {
            // As many as a program has.
            let parts = HeapVector::new(self.gc, 2);
            object.parts.set(self.gc, Some(parts));
            parts
        });
        self.set_part_in(parts, at, part);
    }

    /// The object of `parts` that is at `at`.
    fn part_in(
        &self,
        parts: Gc<'gc, HeapVector<WebGlPart>>,
        at: u32,
    ) -> Option<Gc<'gc, WebGlObject>> {
        let (_, part) = self.find_part(parts, at)?;
        part.object.get(self.gc)
    }

    /// `object` is what `parts` have at `at` from now on.
    fn set_part_in(
        &self,
        parts: Gc<'gc, HeapVector<WebGlPart>>,
        at: u32,
        object: Option<Gc<'gc, WebGlObject>>,
    ) {
        match (self.find_part(parts, at), object) {
            (Some((index, _)), None) => {
                parts.remove(self.gc, index);
            }
            // Pages bind others there again and again.
            (Some((_, part)), Some(_)) => part.object.set(self.gc, object),
            (None, Some(_)) => {
                let part = WebGlPartInit { at, object };
                parts.push(self.gc, self.gc.alloc_in(&sites::OTHER, part));
            }
            (None, None) => {}
        }
    }

    fn find_part(
        &self,
        parts: Gc<'gc, HeapVector<WebGlPart>>,
        at: u32,
    ) -> Option<(usize, Gc<'gc, WebGlPart>)> {
        let mut all =
            (0..parts.len()).filter_map(|index| Some((index, parts.get(self.gc, index)?)));
        all.find(|(_, part)| part.at == at)
    }

    pub fn create_webgl_uniform_location(
        &self,
        program: Gc<'gc, WebGlObject>,
        location: UniformLocation,
    ) -> Gc<'gc, WebGlUniformLocation> {
        let location = WebGlUniformLocationInit {
            program: Some(program),
            location: External::new(location),
            wrapper: (),
        };
        self.gc.alloc_in(&sites::OTHER, location)
    }

    /// Where `location` is, if that is of `program`.
    pub fn webgl_uniform_location(
        &self,
        location: Gc<'gc, WebGlUniformLocation>,
        program: Gc<'gc, WebGlObject>,
    ) -> Option<UniformLocation> {
        let its = location.program.get(self.gc)?;
        Gc::ptr_eq(its, program).then(|| *location.location.get())
    }

    pub fn create_webgl_active_info(&self, info: ActiveInfo) -> Gc<'gc, WebGlActiveInfo> {
        let info = WebGlActiveInfoInit {
            info: External::new(info),
            wrapper: (),
        };
        self.gc.alloc_in(&sites::OTHER, info)
    }

    pub fn webgl_active_info(&self, info: Gc<'gc, WebGlActiveInfo>) -> &'gc ActiveInfo {
        info.into_ref().info.get()
    }

    pub fn create_webgl_shader_precision(
        &self,
        precision: ShaderPrecision,
    ) -> Gc<'gc, WebGlShaderPrecisionFormat> {
        let precision = WebGlShaderPrecisionFormatInit {
            precision: External::new(precision),
            wrapper: (),
        };
        self.gc.alloc_in(&sites::OTHER, precision)
    }

    pub fn webgl_shader_precision(
        &self,
        precision: Gc<'gc, WebGlShaderPrecisionFormat>,
    ) -> ShaderPrecision {
        *precision.into_ref().precision.get()
    }

    pub(crate) fn webgl_uniform_location_wrapper_edge(
        &self,
        location: Gc<'gc, WebGlUniformLocation>,
    ) -> &'gc JsEdge {
        &location.into_ref().wrapper
    }

    pub(crate) fn webgl_active_info_wrapper_edge(
        &self,
        info: Gc<'gc, WebGlActiveInfo>,
    ) -> &'gc JsEdge {
        &info.into_ref().wrapper
    }

    pub(crate) fn webgl_shader_precision_wrapper_edge(
        &self,
        precision: Gc<'gc, WebGlShaderPrecisionFormat>,
    ) -> &'gc JsEdge {
        &precision.into_ref().wrapper
    }

    pub(crate) fn webgl_context_wrapper_edge(
        &self,
        context: Gc<'gc, WebGlRenderingContext>,
    ) -> &'gc JsEdge {
        &context.into_ref().wrapper
    }

    pub(crate) fn webgl_object_wrapper_edge(&self, object: Gc<'gc, WebGlObject>) -> &'gc JsEdge {
        &object.into_ref().wrapper
    }

    pub(crate) fn webgl_extension_wrapper_edge(
        &self,
        extension: Gc<'gc, WebGlExtension>,
    ) -> &'gc JsEdge {
        &extension.into_ref().wrapper
    }
}

/// How many attributes a vertex of `context`'s may have.
fn attributes_of_each(context: &webgl::Context) -> usize {
    usize::try_from(context.limits().max_vertex_attribs).unwrap_or(0)
}

/// Where `context` has buffers bound, but for the one that its vertices have.
fn webgl_buffers<'gc>(context: Gc<'gc, WebGlRenderingContext>) -> [&'gc Member<WebGlObject>; 7] {
    let its = context.into_ref();
    [
        &its.array_buffer,
        &its.copy_read_buffer,
        &its.copy_write_buffer,
        &its.pixel_pack_buffer,
        &its.pixel_unpack_buffer,
        &its.transform_feedback_buffer,
        &its.uniform_buffer,
    ]
}

fn webgl_unit_binding<'gc>(
    unit: Gc<'gc, WebGlTextureUnit>,
    at: WebGlUnitBinding,
) -> &'gc Member<WebGlObject> {
    let unit = unit.into_ref();
    match at {
        WebGlUnitBinding::Flat => &unit.flat,
        WebGlUnitBinding::Cube => &unit.cube,
        WebGlUnitBinding::Volume => &unit.volume,
        WebGlUnitBinding::Layers => &unit.layers,
        WebGlUnitBinding::Sampler => &unit.sampler,
    }
}
