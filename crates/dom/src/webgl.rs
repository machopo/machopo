//! A `<canvas>`'s WebGL context and what a page makes with it (Blink's
//! `WebGLRenderingContextBase` and `WebGLObject`s), over the `webgl` crate's data:
//! here is what they keep alive. OpenGL goes on using what is bound though a page let go
//! of it, so the context keeps that.

use std::cell::Cell;

use elise::{External, Gc, GcObject, HeapVector, JsEdge, Member, Persistent};
use gfx::Size;
use webgl::object::{Buffer, Program, Shader, UniformLocation};
use webgl::{ActiveInfo, ShaderPrecision, WebGlPictureId};

use crate::{Cx, Node, NodeRef, sites};

/// A `<canvas>`'s WebGL context (Blink's `WebGLRenderingContext`).
#[derive(GcObject)]
pub struct WebGlRenderingContext {
    /// Its canvas element (`canvas`), which keeps it.
    canvas: Member<Node>,
    /// Taken and put back (a move, no borrow).
    context: External<Cell<Option<Box<webgl::Context>>>>,
    /// It has called something in this task, which is sent at its end.
    is_used: Cell<bool>,
    /// It has drawn since it was last shown.
    has_drawn: Cell<bool>,
    /// What `bindBuffer` bound to `ARRAY_BUFFER`, and to `ELEMENT_ARRAY_BUFFER`.
    array_buffer: Member<WebGlObject>,
    element_array_buffer: Member<WebGlObject>,
    /// What `useProgram` took.
    program: Member<WebGlObject>,
    /// Each of a vertex' attributes, by its number.
    attributes: Member<HeapVector<WebGlVertexAttribute>>,
    wrapper: JsEdge,
}

/// Where one of a vertex' attributes is read from.
#[derive(GcObject)]
pub struct WebGlVertexAttribute {
    buffer: Member<WebGlObject>,
}

/// What a page made with a context (Blink's `WebGLObject`).
#[derive(GcObject)]
pub struct WebGlObject {
    kind: External<WebGlObjectKind>,
    /// A program's shaders, by their kinds.
    vertex_shader: Member<WebGlObject>,
    fragment_shader: Member<WebGlObject>,
    wrapper: JsEdge,
}

/// Which of the interfaces' it is, with what that has.
pub enum WebGlObjectKind {
    Buffer(Buffer),
    Shader(Shader),
    Program(Program),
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

/// Where a context has a buffer bound.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WebGlBufferTarget {
    Array,
    ElementArray,
}

impl<'gc> Cx<'_, 'gc> {
    /// `canvas`'s WebGL context, if it has one.
    pub fn webgl_context(&self, canvas: NodeRef<'gc>) -> Option<Gc<'gc, WebGlRenderingContext>> {
        self.existing_element_data(canvas)?
            .webgl_context
            .get(self.gc)
    }

    /// `canvas`, which has no context, has one from now on.
    pub fn create_webgl_context(
        &self,
        canvas: NodeRef<'gc>,
        context: webgl::Context,
    ) -> Gc<'gc, WebGlRenderingContext> {
        let count = usize::try_from(context.limits().max_vertex_attribs).unwrap_or(0);
        let attributes = HeapVector::new(self.gc, count);
        for _ in 0..count {
            let attribute = WebGlVertexAttributeInit { buffer: None };
            attributes.push(self.gc, self.gc.alloc_in(&sites::OTHER, attribute));
        }
        let context = self.gc.alloc_in(
            &sites::OTHER,
            WebGlRenderingContextInit {
                canvas: Some(canvas),
                context: External::new(Cell::new(Some(Box::new(context)))),
                is_used: Cell::new(false),
                has_drawn: Cell::new(false),
                array_buffer: None,
                element_array_buffer: None,
                program: None,
                attributes: Some(attributes),
                wrapper: (),
            },
        );
        self.element_data(canvas)
            .webgl_context
            .set(self.gc, Some(context));
        // What it draws on shows with nothing on it, too: without alpha it is black.
        self.webgl_drew(context);
        context
    }

    /// The canvas of `context` may be of another size: with nothing on it, if it is.
    pub(crate) fn resize_webgl(&self, context: Gc<'gc, WebGlRenderingContext>) {
        let (width, height) = self.canvas_size(self.webgl_canvas(context));
        if self.with_webgl(context, |data| data.resize(Size::new(width, height))) {
            self.webgl_drew(context);
        }
    }

    /// `context` has something to show that it hadn't: the next frame does, if its canvas
    /// is in it.
    pub fn webgl_drew(&self, context: Gc<'gc, WebGlRenderingContext>) {
        if !context.has_drawn.replace(true) {
            self.record_canvas_draw(self.webgl_canvas(context));
        }
    }

    /// What the context of `canvas` drew since it was last shown, if it did, and its size,
    /// for the page's frame to show.
    pub fn show_webgl(&self, canvas: NodeRef<'gc>) -> Option<(WebGlPictureId, Size)> {
        let context = self.webgl_context(canvas)?;
        if !context.has_drawn.replace(false) {
            return None;
        }
        self.with_webgl(context, |data| Some((data.show()?, data.size())))
    }

    pub fn webgl_canvas(&self, context: Gc<'gc, WebGlRenderingContext>) -> NodeRef<'gc> {
        context.canvas.get(self.gc).expect("a context's canvas")
    }

    /// `f` on `context`'s data (taken out and put back). What it has to send goes at the
    /// end of the task ([`Cx::send_webgl_commands`]).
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
        cell.set(Some(data));
        result
    }

    /// At the end of a task: what it had WebGL contexts do goes to the GPU process.
    pub fn send_webgl_commands(&self) {
        let Some(used) = self.changes.used_webgl.take() else {
            return;
        };
        let used = used.get(self.gc);
        for index in 0..used.len() {
            if let Some(context) = used.get(self.gc, index) {
                self.with_webgl(context, webgl::Context::send);
                context.is_used.set(false);
            }
        }
    }

    pub fn create_webgl_object(&self, kind: WebGlObjectKind) -> Gc<'gc, WebGlObject> {
        self.gc.alloc_in(
            &sites::OTHER,
            WebGlObjectInit {
                kind: External::new(kind),
                vertex_shader: None,
                fragment_shader: None,
                wrapper: (),
            },
        )
    }

    pub fn webgl_object_kind(&self, object: Gc<'gc, WebGlObject>) -> &'gc WebGlObjectKind {
        object.into_ref().kind.get()
    }

    /// The buffer that `context` has bound to `target`.
    pub fn webgl_buffer(
        &self,
        context: Gc<'gc, WebGlRenderingContext>,
        target: WebGlBufferTarget,
    ) -> Option<Gc<'gc, WebGlObject>> {
        webgl_buffer(context, target).get(self.gc)
    }

    pub fn set_webgl_buffer(
        &self,
        context: Gc<'gc, WebGlRenderingContext>,
        target: WebGlBufferTarget,
        buffer: Option<Gc<'gc, WebGlObject>>,
    ) {
        webgl_buffer(context, target).set(self.gc, buffer);
    }

    /// `context` reads a vertex' attribute `index` from `buffer`. Whether there is that
    /// attribute.
    pub fn set_webgl_attribute(
        &self,
        context: Gc<'gc, WebGlRenderingContext>,
        index: u32,
        buffer: Option<Gc<'gc, WebGlObject>>,
    ) -> bool {
        let attribute = self.webgl_attribute(context, index);
        if let Some(attribute) = attribute {
            attribute.buffer.set(self.gc, buffer);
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

    fn webgl_attribute(
        &self,
        context: Gc<'gc, WebGlRenderingContext>,
        index: u32,
    ) -> Option<Gc<'gc, WebGlVertexAttribute>> {
        let attributes = self.webgl_attributes(context);
        let index = usize::try_from(index).unwrap_or(usize::MAX);
        (index < attributes.len()).then(|| attributes.get(self.gc, index))?
    }

    /// `buffer` is deleted: `context` has it bound to nothing any more.
    pub fn unbind_webgl_buffer(
        &self,
        context: Gc<'gc, WebGlRenderingContext>,
        buffer: Gc<'gc, WebGlObject>,
    ) {
        let unbind = |from: &Member<WebGlObject>| {
            if from
                .get(self.gc)
                .is_some_and(|bound| Gc::ptr_eq(bound, buffer))
            {
                from.set(self.gc, None);
            }
        };
        unbind(&context.array_buffer);
        unbind(&context.element_array_buffer);
        let attributes = self.webgl_attributes(context);
        for index in 0..attributes.len() {
            if let Some(attribute) = attributes.get(self.gc, index) {
                unbind(&attribute.buffer);
            }
        }
    }

    fn webgl_attributes(
        &self,
        context: Gc<'gc, WebGlRenderingContext>,
    ) -> Gc<'gc, HeapVector<WebGlVertexAttribute>> {
        let attributes = context.attributes.get(self.gc);
        attributes.expect("a context's attributes")
    }

    /// The program that `context` draws with.
    pub fn webgl_program(
        &self,
        context: Gc<'gc, WebGlRenderingContext>,
    ) -> Option<Gc<'gc, WebGlObject>> {
        context.program.get(self.gc)
    }

    pub fn set_webgl_program(
        &self,
        context: Gc<'gc, WebGlRenderingContext>,
        program: Option<Gc<'gc, WebGlObject>>,
    ) {
        context.program.set(self.gc, program);
    }

    /// The shaders of `program`, that of its vertices first.
    pub fn webgl_shaders(
        &self,
        program: Gc<'gc, WebGlObject>,
    ) -> impl Iterator<Item = Gc<'gc, WebGlObject>> + use<'gc> {
        let shaders = [&program.vertex_shader, &program.fragment_shader];
        shaders
            .map(|shader| shader.get(self.gc))
            .into_iter()
            .flatten()
    }

    /// `program` has `shader`, which is one. Whether it had none of its kind before.
    pub fn add_webgl_shader(
        &self,
        program: Gc<'gc, WebGlObject>,
        shader: Gc<'gc, WebGlObject>,
    ) -> bool {
        let of_its_kind = self.webgl_shader_of_kind(program, shader);
        let has_none = of_its_kind.get(self.gc).is_none();
        if has_none {
            of_its_kind.set(self.gc, Some(shader));
        }
        has_none
    }

    /// `program` doesn't have `shader` any more. Whether it had it.
    pub fn remove_webgl_shader(
        &self,
        program: Gc<'gc, WebGlObject>,
        shader: Gc<'gc, WebGlObject>,
    ) -> bool {
        let of_its_kind = self.webgl_shader_of_kind(program, shader);
        let has_it = of_its_kind
            .get(self.gc)
            .is_some_and(|its| Gc::ptr_eq(its, shader));
        if has_it {
            of_its_kind.set(self.gc, None);
        }
        has_it
    }

    /// Where `program` has a shader of the kind that `shader` is.
    fn webgl_shader_of_kind(
        &self,
        program: Gc<'gc, WebGlObject>,
        shader: Gc<'gc, WebGlObject>,
    ) -> &'gc Member<WebGlObject> {
        let program = program.into_ref();
        match self.webgl_object_kind(shader) {
            WebGlObjectKind::Shader(shader) if shader.kind() == webgl::gl::VERTEX_SHADER => {
                &program.vertex_shader
            }
            _ => &program.fragment_shader,
        }
    }

    /// `program`, which is gone, has no shaders any more: those it had.
    pub fn take_webgl_shaders(
        &self,
        program: Gc<'gc, WebGlObject>,
    ) -> impl Iterator<Item = Gc<'gc, WebGlObject>> + use<'gc> {
        let shaders = self.webgl_shaders(program);
        program.vertex_shader.set(self.gc, None);
        program.fragment_shader.set(self.gc, None);
        shaders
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
}

fn webgl_buffer<'gc>(
    context: Gc<'gc, WebGlRenderingContext>,
    target: WebGlBufferTarget,
) -> &'gc Member<WebGlObject> {
    let context = context.into_ref();
    match target {
        WebGlBufferTarget::Array => &context.array_buffer,
        WebGlBufferTarget::ElementArray => &context.element_array_buffer,
    }
}
