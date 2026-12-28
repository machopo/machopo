//! A `<canvas>`'s WebGL context and what a page makes with it (Blink's
//! `WebGLRenderingContextBase` and `WebGLObject`s), over the `webgl` crate's data:
//! here is what they keep alive. OpenGL goes on using what is bound though a page let go
//! of it, so the context keeps that.

use std::cell::Cell;

use elise::{External, Gc, GcObject, HeapVector, JsEdge, Member, Persistent};
use gfx::Size;
use webgl::object::{Buffer, Framebuffer, Program, Renderbuffer, Shader, Texture, UniformLocation};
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
    // What is bound, by `WebGlBinding`.
    array_buffer: Member<WebGlObject>,
    element_array_buffer: Member<WebGlObject>,
    framebuffer: Member<WebGlObject>,
    program: Member<WebGlObject>,
    renderbuffer: Member<WebGlObject>,
    /// The units with textures, by their numbers, till the last that had one.
    texture_units: Member<HeapVector<WebGlTextureUnit>>,
    /// Each of a vertex' attributes, by its number.
    attributes: Member<HeapVector<WebGlVertexAttribute>>,
    wrapper: JsEdge,
}

/// Where one of a vertex' attributes is read from.
#[derive(GcObject)]
pub struct WebGlVertexAttribute {
    buffer: Member<WebGlObject>,
}

/// The textures that a unit has.
#[derive(GcObject)]
pub struct WebGlTextureUnit {
    flat: Member<WebGlObject>,
    cube: Member<WebGlObject>,
}

/// What a page made with a context (Blink's `WebGLObject`).
#[derive(GcObject)]
pub struct WebGlObject {
    kind: External<WebGlObjectKind>,
    /// A program's shaders, by their kinds, and what a framebuffer has, by its attachment
    /// points. None till there is one.
    parts: Member<HeapVector<WebGlPart>>,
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
    Renderbuffer(Renderbuffer),
    Shader(Shader),
    Texture(Texture),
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
    ElementArrayBuffer,
    /// None is the canvas.
    Framebuffer,
    /// What it draws with.
    Program,
    Renderbuffer,
}

/// Which of a unit's textures.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WebGlTextureTarget {
    Flat,
    Cube,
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
                framebuffer: None,
                program: None,
                renderbuffer: None,
                texture_units: Some(HeapVector::new(self.gc, 1)),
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
                parts: None,
                wrapper: (),
            },
        )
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
        webgl_binding(context, at).get(self.gc)
    }

    pub fn set_webgl_bound(
        &self,
        context: Gc<'gc, WebGlRenderingContext>,
        at: WebGlBinding,
        object: Option<Gc<'gc, WebGlObject>>,
    ) {
        webgl_binding(context, at).set(self.gc, object);
    }

    /// The texture that the unit `unit` of `context` has.
    pub fn webgl_texture(
        &self,
        context: Gc<'gc, WebGlRenderingContext>,
        unit: usize,
        target: WebGlTextureTarget,
    ) -> Option<Gc<'gc, WebGlObject>> {
        let units = self.webgl_texture_units(context);
        let unit = (unit < units.len()).then(|| units.get(self.gc, unit))??;
        webgl_unit_texture(unit, target).get(self.gc)
    }

    /// `unit` is one of those that `context` has: OpenGL's limit is what bounds it.
    pub fn set_webgl_texture(
        &self,
        context: Gc<'gc, WebGlRenderingContext>,
        unit: usize,
        target: WebGlTextureTarget,
        texture: Option<Gc<'gc, WebGlObject>>,
    ) {
        let units = self.webgl_texture_units(context);
        while units.len() <= unit {
            let empty = WebGlTextureUnitInit {
                flat: None,
                cube: None,
            };
            units.push(self.gc, self.gc.alloc_in(&sites::OTHER, empty));
        }
        if let Some(unit) = units.get(self.gc, unit) {
            webgl_unit_texture(unit, target).set(self.gc, texture);
        }
    }

    fn webgl_texture_units(
        &self,
        context: Gc<'gc, WebGlRenderingContext>,
    ) -> Gc<'gc, HeapVector<WebGlTextureUnit>> {
        let units = context.texture_units.get(self.gc);
        units.expect("a context's texture units")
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

    /// `object` is deleted: `context` has it bound nowhere any more, and nor does the
    /// framebuffer have it that is bound. Those that aren't keep it, as in OpenGL.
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
                unbind(&context.array_buffer);
                unbind(&context.element_array_buffer);
                let attributes = self.webgl_attributes(context);
                for index in 0..attributes.len() {
                    if let Some(attribute) = attributes.get(self.gc, index) {
                        unbind(&attribute.buffer);
                    }
                }
            }
            WebGlObjectKind::Framebuffer(_) => unbind(&context.framebuffer),
            WebGlObjectKind::Renderbuffer(_) => {
                unbind(&context.renderbuffer);
                self.detach_webgl_object(context, object);
            }
            WebGlObjectKind::Texture(_) => {
                let units = self.webgl_texture_units(context);
                for index in 0..units.len() {
                    if let Some(unit) = units.get(self.gc, index) {
                        unbind(&unit.flat);
                        unbind(&unit.cube);
                    }
                }
                self.detach_webgl_object(context, object);
            }
            // A deleted one stays where it is.
            WebGlObjectKind::Program(_) | WebGlObjectKind::Shader(_) => {}
        }
    }

    /// The framebuffer that `context` has bound doesn't have `object` any more.
    fn detach_webgl_object(
        &self,
        context: Gc<'gc, WebGlRenderingContext>,
        object: Gc<'gc, WebGlObject>,
    ) {
        let framebuffer = context.framebuffer.get(self.gc);
        let Some(parts) = framebuffer.and_then(|framebuffer| framebuffer.parts.get(self.gc)) else {
            return;
        };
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
        let attributes = context.attributes.get(self.gc);
        attributes.expect("a context's attributes")
    }

    /// What `object` has at `at`.
    pub fn webgl_part(
        &self,
        object: Gc<'gc, WebGlObject>,
        at: u32,
    ) -> Option<Gc<'gc, WebGlObject>> {
        let (parts, index) = self.webgl_part_index(object, at)?;
        parts.get(self.gc, index)?.object.get(self.gc)
    }

    /// `object` has `part` at `at`, and nothing else there.
    pub fn set_webgl_part(
        &self,
        object: Gc<'gc, WebGlObject>,
        at: u32,
        part: Option<Gc<'gc, WebGlObject>>,
    ) {
        if let Some((parts, index)) = self.webgl_part_index(object, at) {
            parts.remove(self.gc, index);
        }
        let Some(part) = part else {
            return;
        };
        let parts = object.parts.get(self.gc).unwrap_or_else(|| {
            // As many as a program has.
            let parts = HeapVector::new(self.gc, 2);
            object.parts.set(self.gc, Some(parts));
            parts
        });
        let part = WebGlPartInit {
            at,
            object: Some(part),
        };
        parts.push(self.gc, self.gc.alloc_in(&sites::OTHER, part));
    }

    /// Where the list of what `object` has has that at `at`.
    fn webgl_part_index(
        &self,
        object: Gc<'gc, WebGlObject>,
        at: u32,
    ) -> Option<(Gc<'gc, HeapVector<WebGlPart>>, usize)> {
        let parts = object.parts.get(self.gc)?;
        let is_there = |index: &usize| parts.get(self.gc, *index).is_some_and(|part| part.at == at);
        Some((parts, (0..parts.len()).find(is_there)?))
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

fn webgl_binding<'gc>(
    context: Gc<'gc, WebGlRenderingContext>,
    at: WebGlBinding,
) -> &'gc Member<WebGlObject> {
    let context = context.into_ref();
    match at {
        WebGlBinding::ArrayBuffer => &context.array_buffer,
        WebGlBinding::ElementArrayBuffer => &context.element_array_buffer,
        WebGlBinding::Framebuffer => &context.framebuffer,
        WebGlBinding::Program => &context.program,
        WebGlBinding::Renderbuffer => &context.renderbuffer,
    }
}

fn webgl_unit_texture<'gc>(
    unit: Gc<'gc, WebGlTextureUnit>,
    target: WebGlTextureTarget,
) -> &'gc Member<WebGlObject> {
    let unit = unit.into_ref();
    match target {
        WebGlTextureTarget::Flat => &unit.flat,
        WebGlTextureTarget::Cube => &unit.cube,
    }
}
