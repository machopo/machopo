//! `WebGLRenderingContext`, `WebGL2RenderingContext` and what they make (WebGL's
//! specification, over OpenGL ES'), over `dom`'s context and the `webgl` crate's data. What a
//! member draws goes to the GPU process at the end of the task; what it asks is waited for, if
//! it isn't known here.

pub(crate) mod extension;
pub(crate) mod webgl2;

use canvas::bitmap::{ImageBitmapOptions, ImageBitmapSourceData, PremultiplyAlpha};
use dom::{
    Event, EventFlags, NameId, NodeRef, NodeRoot, TargetRoot, WebGlActiveInfo, WebGlBinding,
    WebGlObject, WebGlObjectKind, WebGlRenderingContext, WebGlShaderPrecisionFormat,
    WebGlTextureTarget, WebGlUniformLocation,
};
use elise::{Gc, Persistent};
use gfx::{AlphaType, Size};
use webgl::gl;
use webgl::object::{Buffer, Framebuffer, Program, Renderbuffer, Shader, Texture, VertexArray};
use webgl::{
    ActiveInfo, Area, ArrayKind, Attributes, Command, Created, Extension, Gpu, Image, NoContext,
    Parameter, Plain, PowerPreference, ReadBack, Source, UniformKind, Unpack, Wanted, WebGlVersion,
};

use self::extension::OfContext;
use crate::event_target::dispatch;
use crate::interfaces::{
    CanvasContextCreationAttributes, WebGLContextAttributes, WebGLContextEventInit,
};
use crate::typed::{
    BufferDataSource, ImageBitmapSourceParam, NumberVec, OpFront, ScriptHost, WebGlParameterRet,
};
use crate::{ApiCx, ApiError, DomException, DomStr, ExceptionName, names};

type Context<'gc> = Gc<'gc, WebGlRenderingContext>;
type Object<'gc> = Gc<'gc, WebGlObject>;
type Location<'gc> = Gc<'gc, WebGlUniformLocation>;

/// `getContext("webgl")` or `getContext("webgl2")` where `canvas` has no context yet: a new
/// one for `options`. If there can't be one, the canvas hears why.
pub(crate) fn create_context<H: ScriptHost>(
    host: &mut H,
    canvas: NodeRoot,
    version: WebGlVersion,
    options: Option<&CanvasContextCreationAttributes>,
) -> Result<Option<Persistent<WebGlRenderingContext>>, ApiError> {
    let attributes = attributes(options.unwrap_or(&CanvasContextCreationAttributes::default()))?;
    let created: Result<_, NoContext> = host.mutate(|cx| {
        let canvas = canvas.get(cx.gc);
        let wanted = Wanted {
            version,
            size: size_of(cx, canvas),
            buffer: attributes.drawing_buffer(),
            may_take_place: true,
        };
        let (gpu, created) = ask_for(cx, canvas, wanted)?;
        let context = webgl::Context::new(gpu, wanted.version, created, attributes, wanted.size);
        let context = cx.create_webgl_context(canvas, context);
        Ok(Persistent::new(cx.gc, context))
    });
    Ok(match created {
        Ok(context) => Some(context),
        Err(why) => {
            let event = names::event::WEBGLCONTEXTCREATIONERROR;
            fire(host, canvas, event, why.message());
            None
        }
    })
}

fn size_of<'gc>(cx: &ApiCx<'_, 'gc>, canvas: NodeRef<'gc>) -> Size {
    let (width, height) = cx.canvas_size(canvas);
    Size::new(width, height)
}

fn ask_for<'gc>(
    cx: &ApiCx<'_, 'gc>,
    canvas: NodeRef<'gc>,
    wanted: Wanted,
) -> Result<(Box<dyn Gpu>, Created), NoContext> {
    let document = cx.node_id(cx.document_of(canvas));
    let canvas = cx.node_id(canvas);
    let made = cx.lend_frame_layout(Some(document), |layout| {
        layout.create_webgl_context(canvas, wanted)
    });
    made.unwrap_or(Err(NoContext::NoGpu))
}

/// The canvas hears that its context is lost, and has another later if script wants one,
/// which it says by preventing the event's default.
pub(crate) fn run_lost<H: ScriptHost>(host: &mut H, canvas: &NodeRoot) {
    let is_wanted = !fire(host, canvas.clone(), names::event::WEBGLCONTEXTLOST, "");
    host.mutate(|cx| {
        if let Some(context) = cx.webgl_context(canvas.get(cx.gc)) {
            let time = cx.with_webgl(context, |data| data.heard_of_loss(is_wanted));
            cx.restore_webgl_after(context, time);
        }
    });
}

/// It is time to try to have another in place of the context of `canvas` that is lost.
pub(crate) fn run_restore<H: ScriptHost>(host: &mut H, canvas: &NodeRoot) {
    let is_there = host.mutate(|cx| {
        let canvas = canvas.get(cx.gc);
        let Some(context) = cx.webgl_context(canvas) else {
            return false;
        };
        let size = size_of(cx, canvas);
        let Some(wanted) = cx.with_webgl(context, |data| data.take_due(size)) else {
            return false;
        };
        match ask_for(cx, canvas, wanted) {
            Ok((gpu, created)) => {
                cx.restore_webgl(context, gpu, created);
                true
            }
            Err(_) => {
                let time = cx.with_webgl(context, webgl::Context::cant_restore);
                cx.restore_webgl_after(context, time);
                false
            }
        }
    });
    if is_there {
        fire(host, canvas.clone(), names::event::WEBGLCONTEXTRESTORED, "");
    }
}

/// Fires `event` at `canvas`, a `WebGLContextEvent` that says `message`. Whether script
/// didn't prevent its default.
fn fire<H: ScriptHost>(host: &mut H, canvas: NodeRoot, event: NameId, message: &str) -> bool {
    let event = host.mutate(|cx| {
        let window = cx.window_of(cx.document_of(canvas.get(cx.gc)));
        let flags = EventFlags {
            cancelable: true,
            trusted: true,
            ..EventFlags::default()
        };
        let event = cx.create_event(event, flags, window.map(|window| cx.window_context(window)));
        cx.set_webgl_context_event_data(event, message.into());
        Persistent::new(cx.gc, event)
    });
    dispatch(host, &TargetRoot::Node(canvas), &event)
}

/// `new WebGLContextEvent(type, eventInit)`.
pub(crate) fn construct_context_event<'gc, O: OpFront>(
    op: &mut O,
    cx: &ApiCx<'_, 'gc>,
    event_type: &str,
    init: &WebGLContextEventInit,
) -> Result<Gc<'gc, Event>, ApiError> {
    let flags = EventFlags {
        bubbles: init.bubbles,
        cancelable: init.cancelable,
        composed: init.composed,
        trusted: false,
    };
    let event = cx.create_event(names::intern(event_type), flags, op.current_context(cx));
    cx.set_webgl_context_event_data(event, init.statusMessage.as_str().into());
    Ok(event)
}

pub(crate) fn status_message<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, Event>,
) -> Result<DomStr<'gc>, ApiError> {
    let message = cx.webgl_context_event_message(this);
    let message = message.expect("the front end's checks: a WebGLContextEvent");
    Ok(DomStr::Owned(message.clone()))
}

pub(crate) fn attributes(
    options: &CanvasContextCreationAttributes,
) -> Result<Attributes, ApiError> {
    let power_preference = match options.powerPreference.as_str() {
        "default" => PowerPreference::Default,
        "low-power" => PowerPreference::LowPower,
        "high-performance" => PowerPreference::HighPerformance,
        other => {
            return Err(ApiError::type_error(format!(
                "Failed to execute 'getContext' on 'HTMLCanvasElement': The provided value '{other}' is not a valid enum value of type WebGLPowerPreference."
            )));
        }
    };
    Ok(Attributes {
        alpha: options.alpha,
        depth: options.depth,
        stencil: options.stencil,
        antialias: options.antialias,
        // It goes with the page.
        desynchronized: false,
        premultiplied_alpha: options.premultipliedAlpha,
        preserve_drawing_buffer: options.preserveDrawingBuffer,
        power_preference,
        fail_if_major_performance_caveat: options.failIfMajorPerformanceCaveat,
    })
}

// What a checked argument is.

const CHECKED: &str = "an argument's interface was checked";

macro_rules! checked {
    ($($name:ident is $kind:ident;)*) => {$(
        fn $name<'gc>(cx: &ApiCx<'_, 'gc>, object: Object<'gc>) -> &'gc $kind {
            match cx.webgl_object_kind(object) {
                WebGlObjectKind::$kind(object) => object,
                _ => unreachable!("{CHECKED}"),
            }
        }
    )*};
}

checked! {
    buffer_of is Buffer;
    framebuffer_of is Framebuffer;
    program_of is Program;
    renderbuffer_of is Renderbuffer;
    shader_of is Shader;
    texture_of is Texture;
    vertex_array_of is VertexArray;
}

fn run<'gc>(cx: &ApiCx<'_, 'gc>, this: Context<'gc>, command: &Command<'_>) {
    cx.with_webgl(this, |context| context.run(command));
}

/// As [`run`], a command that draws: if on the canvas, the page's next frame shows it.
fn draw<'gc>(cx: &ApiCx<'_, 'gc>, this: Context<'gc>, command: &Command<'_>) {
    draw_by(cx, this, |context| context.run(command));
}

/// The same of `f`.
fn draw_by<'gc>(cx: &ApiCx<'_, 'gc>, this: Context<'gc>, f: impl FnOnce(&mut webgl::Context)) {
    let is_on_canvas = cx.with_webgl(this, |context| {
        f(context);
        context.draws_on_canvas()
    });
    if is_on_canvas {
        cx.webgl_drew(this);
    }
}

fn fail<'gc>(cx: &ApiCx<'_, 'gc>, this: Context<'gc>, error: u32) {
    cx.with_webgl(this, |context| context.fail(error));
}

// The context.

pub(crate) fn canvas<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Context<'gc>,
) -> Result<NodeRef<'gc>, ApiError> {
    Ok(cx.webgl_canvas(this))
}

/// 0 once it is lost, as the height is.
pub(crate) fn drawing_buffer_width<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Context<'gc>,
) -> Result<i32, ApiError> {
    let (width, _) = drawing_buffer(cx, this);
    Ok(width)
}

pub(crate) fn drawing_buffer_height<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Context<'gc>,
) -> Result<i32, ApiError> {
    let (_, height) = drawing_buffer(cx, this);
    Ok(height)
}

fn drawing_buffer<'gc>(cx: &ApiCx<'_, 'gc>, this: Context<'gc>) -> (i32, i32) {
    let side = |side| i32::try_from(side).unwrap_or(i32::MAX);
    let Size { width, height } = cx.with_webgl(this, |context| context.size());
    (side(width), side(height))
}

pub(crate) fn get_context_attributes<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Context<'gc>,
) -> Result<Option<WebGLContextAttributes>, ApiError> {
    let attributes = cx.with_webgl(this, |context| context.attributes());
    Ok(attributes.map(|attributes| WebGLContextAttributes {
        alpha: attributes.alpha,
        antialias: attributes.antialias,
        depth: attributes.depth,
        desynchronized: attributes.desynchronized,
        failIfMajorPerformanceCaveat: attributes.fail_if_major_performance_caveat,
        powerPreference: match attributes.power_preference {
            PowerPreference::Default => "default",
            PowerPreference::LowPower => "low-power",
            PowerPreference::HighPerformance => "high-performance",
        }
        .to_owned(),
        premultipliedAlpha: attributes.premultiplied_alpha,
        preserveDrawingBuffer: attributes.preserve_drawing_buffer,
        stencil: attributes.stencil,
    }))
}

pub(crate) fn is_context_lost<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Context<'gc>,
) -> Result<bool, ApiError> {
    Ok(cx.with_webgl(this, webgl::Context::is_lost_now))
}

pub(crate) fn get_error<'gc>(cx: &ApiCx<'_, 'gc>, this: Context<'gc>) -> Result<u32, ApiError> {
    Ok(cx.with_webgl(this, webgl::Context::take_error))
}

pub(crate) fn flush<'gc>(cx: &ApiCx<'_, 'gc>, this: Context<'gc>) -> Result<(), ApiError> {
    cx.with_webgl(this, |context| {
        context.run(&Command::Flush);
        context.send();
    });
    Ok(())
}

/// `getParameter`.
pub(crate) fn get_parameter<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Context<'gc>,
    name: u32,
) -> Result<WebGlParameterRet<'gc>, ApiError> {
    let bound = match name {
        gl::ARRAY_BUFFER_BINDING => cx.webgl_bound(this, WebGlBinding::ArrayBuffer),
        gl::ELEMENT_ARRAY_BUFFER_BINDING => cx.webgl_bound(this, WebGlBinding::ElementArrayBuffer),
        gl::CURRENT_PROGRAM => cx.webgl_bound(this, WebGlBinding::Program),
        gl::FRAMEBUFFER_BINDING => cx.webgl_bound(this, WebGlBinding::Framebuffer),
        gl::RENDERBUFFER_BINDING => cx.webgl_bound(this, WebGlBinding::Renderbuffer),
        gl::TEXTURE_BINDING_2D => bound_texture(cx, this, WebGlTextureTarget::Flat),
        gl::TEXTURE_BINDING_CUBE_MAP => bound_texture(cx, this, WebGlTextureTarget::Cube),
        gl::VERTEX_ARRAY_BINDING if has_vertex_arrays(cx, this) => cx.webgl_vertex_array(this),
        _ => match webgl2::buffer_binding_called(name).filter(|_| is_2(cx, this)) {
            Some(at) => cx.webgl_bound(this, at),
            None => {
                let parameter = cx.with_webgl(this, |context| context.parameter(name));
                return Ok(WebGlParameterRet::Value(parameter));
            }
        },
    };
    Ok(object_or_null(cx, this, bound))
}

fn is_2<'gc>(cx: &ApiCx<'_, 'gc>, this: Context<'gc>) -> bool {
    cx.with_webgl(this, |context| context.version() == WebGlVersion::Two)
}

fn has_vertex_arrays<'gc>(cx: &ApiCx<'_, 'gc>, this: Context<'gc>) -> bool {
    let by = Extension::OesVertexArrayObject;
    is_2(cx, this) || cx.with_webgl(this, |context| context.has_extension(by))
}

/// That of the unit that is active.
fn bound_texture<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Context<'gc>,
    target: WebGlTextureTarget,
) -> Option<Object<'gc>> {
    let unit = cx.with_webgl(this, |context| context.active_unit());
    cx.webgl_texture(this, unit, target)
}

/// `object`, which `this` uses, for a page that asks what that is.
fn object_or_null<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Context<'gc>,
    object: Option<Object<'gc>>,
) -> WebGlParameterRet<'gc> {
    let is_lost = cx.with_webgl(this, |context| context.is_lost());
    let object = object.filter(|_| !is_lost);
    object.map_or(
        WebGlParameterRet::Value(Parameter::None),
        WebGlParameterRet::Object,
    )
}

pub(crate) fn is_enabled<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Context<'gc>,
    capability: u32,
) -> Result<bool, ApiError> {
    Ok(cx.with_webgl(this, |context| context.is_enabled(capability)))
}

/// The members that take numbers and have OpenGL ES' function called with them: a context's,
/// and some of extensions.
macro_rules! plain_members {
    ($($name:ident = $function:ident($($argument:ident: $kind:ty),*);)*) => {$(
        pub(crate) fn $function<'gc>(
            cx: &ApiCx<'_, 'gc>,
            this: impl OfContext<'gc>,
            $($argument: $kind),*
        ) -> Result<(), ApiError> {
            if let Some(this) = this.context(cx) {
                let plain = Plain::$name { $($argument),* };
                cx.with_webgl(this, |context| context.plain(plain));
            }
            Ok(())
        }
    )*};
}

webgl::plain_webgl_functions!(plain_members);

// What is drawn, and where.

pub(crate) fn clear<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Context<'gc>,
    mask: u32,
) -> Result<(), ApiError> {
    draw(cx, this, &Command::Clear { mask });
    Ok(())
}

pub(crate) fn color_mask<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Context<'gc>,
    red: bool,
    green: bool,
    blue: bool,
    alpha: bool,
) -> Result<(), ApiError> {
    run(cx, this, &Command::ColorMask([red, green, blue, alpha]));
    Ok(())
}

pub(crate) fn draw_arrays<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Context<'gc>,
    mode: u32,
    first: i32,
    count: i32,
) -> Result<(), ApiError> {
    draw(cx, this, &Command::DrawArrays { mode, first, count });
    Ok(())
}

/// The indices are in the buffer that is bound to `ELEMENT_ARRAY_BUFFER`.
pub(crate) fn draw_elements<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Context<'gc>,
    mode: u32,
    count: i32,
    kind: u32,
    offset: i64,
) -> Result<(), ApiError> {
    if let Some(offset) = cx.with_webgl(this, |context| context.offset(offset)) {
        let command = Command::DrawElements {
            mode,
            count,
            kind,
            offset,
        };
        draw(cx, this, &command);
    }
    Ok(())
}

// Buffers, and how a vertex shader reads them.

pub(crate) fn create_buffer<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Context<'gc>,
) -> Result<Object<'gc>, ApiError> {
    let buffer = cx.with_webgl(this, webgl::Context::create_buffer);
    Ok(cx.create_webgl_object(WebGlObjectKind::Buffer(buffer)))
}

pub(crate) fn delete_buffer<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Context<'gc>,
    buffer: Option<Object<'gc>>,
) -> Result<(), ApiError> {
    if let Some(object) = buffer {
        let buffer = buffer_of(cx, object);
        if cx.with_webgl(this, |context| context.delete_buffer(buffer)) {
            cx.unbind_webgl_object(this, object);
        }
    }
    Ok(())
}

pub(crate) fn is_buffer<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Context<'gc>,
    buffer: Option<Object<'gc>>,
) -> Result<bool, ApiError> {
    Ok(buffer.is_some_and(|buffer| {
        let buffer = buffer_of(cx, buffer);
        cx.with_webgl(this, |context| context.is_buffer(buffer))
    }))
}

pub(crate) fn bind_buffer<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Context<'gc>,
    target: u32,
    object: Option<Object<'gc>>,
) -> Result<(), ApiError> {
    let buffer = object.map(|object| buffer_of(cx, object));
    if cx.with_webgl(this, |context| context.bind_buffer(target, buffer))
        && let Some(at) = buffer_binding(target)
    {
        cx.set_webgl_bound(this, at, object);
    }
    Ok(())
}

/// Where a context has the buffer that is bound to `target`.
fn buffer_binding(target: u32) -> Option<WebGlBinding> {
    Some(match target {
        gl::ARRAY_BUFFER => WebGlBinding::ArrayBuffer,
        gl::COPY_READ_BUFFER => WebGlBinding::CopyReadBuffer,
        gl::COPY_WRITE_BUFFER => WebGlBinding::CopyWriteBuffer,
        gl::ELEMENT_ARRAY_BUFFER => WebGlBinding::ElementArrayBuffer,
        gl::PIXEL_PACK_BUFFER => WebGlBinding::PixelPackBuffer,
        gl::PIXEL_UNPACK_BUFFER => WebGlBinding::PixelUnpackBuffer,
        gl::TRANSFORM_FEEDBACK_BUFFER => WebGlBinding::TransformFeedbackBuffer,
        gl::UNIFORM_BUFFER => WebGlBinding::UniformBuffer,
        _ => return None,
    })
}

pub(crate) fn buffer_data<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Context<'gc>,
    target: u32,
    source: BufferDataSource,
    usage: u32,
) -> Result<(), ApiError> {
    cx.with_webgl(this, |context| match source {
        BufferDataSource::Size(size) => context.run(&Command::BufferData {
            target,
            size,
            usage,
        }),
        BufferDataSource::Bytes(data) => context.buffer_data(target, &data, usage),
        BufferDataSource::Null => context.fail(gl::INVALID_VALUE),
    });
    Ok(())
}

pub(crate) fn buffer_sub_data<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Context<'gc>,
    target: u32,
    offset: i64,
    data: Vec<u8>,
) -> Result<(), ApiError> {
    cx.with_webgl(this, |context| {
        context.buffer_sub_data(target, offset, &data)
    });
    Ok(())
}

#[expect(clippy::too_many_arguments, reason = "WebGL's")]
pub(crate) fn vertex_attrib_pointer<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Context<'gc>,
    index: u32,
    size: i32,
    kind: u32,
    normalized: bool,
    stride: i32,
    offset: i64,
) -> Result<(), ApiError> {
    set_attribute_pointer(cx, this, index, normalized, offset, |offset| {
        Command::VertexAttribPointer {
            index,
            size,
            kind,
            normalized,
            stride,
            offset,
        }
    });
    Ok(())
}

/// The attribute `index` is read from `offset` of the buffer that is bound on, as
/// `command` says.
fn set_attribute_pointer<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Context<'gc>,
    index: u32,
    is_normalized: bool,
    offset: i64,
    command: impl FnOnce(u32) -> Command<'static>,
) {
    let offset = cx.with_webgl(this, |context| {
        let is_one = context.has_attribute(index);
        is_one.then(|| context.offset(offset)).flatten()
    });
    let Some(offset) = offset else {
        return;
    };
    let buffer = cx.webgl_bound(this, WebGlBinding::ArrayBuffer);
    // OpenGL would take it for an address.
    if buffer.is_none() && offset != 0 {
        return fail(cx, this, gl::INVALID_OPERATION);
    }
    cx.set_webgl_attribute(this, index, buffer, is_normalized);
    run(cx, this, &command(offset));
}

pub(crate) fn get_buffer_parameter<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Context<'gc>,
    target: u32,
    name: u32,
) -> Result<WebGlParameterRet<'gc>, ApiError> {
    let parameter = cx.with_webgl(this, |context| context.buffer_parameter(target, name));
    Ok(WebGlParameterRet::Value(parameter))
}

pub(crate) fn get_vertex_attrib<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Context<'gc>,
    index: u32,
    name: u32,
) -> Result<WebGlParameterRet<'gc>, ApiError> {
    if name == gl::VERTEX_ATTRIB_ARRAY_BUFFER_BINDING {
        let is_one = cx.with_webgl(this, |context| context.has_attribute(index));
        let buffer = is_one.then(|| cx.webgl_attribute_buffer(this, index));
        return Ok(object_or_null(cx, this, buffer.flatten()));
    }
    if name == gl::VERTEX_ATTRIB_ARRAY_NORMALIZED {
        let is_one = cx.with_webgl(this, |context| {
            context.has_attribute(index) && !context.is_lost()
        });
        let parameter = if is_one {
            Parameter::Bool(cx.is_webgl_attribute_normalized(this, index))
        } else {
            Parameter::None
        };
        return Ok(WebGlParameterRet::Value(parameter));
    }
    let parameter = cx.with_webgl(this, |context| context.attribute_parameter(index, name));
    Ok(WebGlParameterRet::Value(parameter))
}

pub(crate) fn get_vertex_attrib_offset<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Context<'gc>,
    index: u32,
    name: u32,
) -> Result<i32, ApiError> {
    Ok(cx.with_webgl(this, |context| context.attribute_offset(index, name)))
}

/// What an attribute is that no buffer is read for. Those that a page doesn't tell are 0,
/// the last 1.
fn set_attribute<'gc, const N: usize>(
    cx: &ApiCx<'_, 'gc>,
    this: Context<'gc>,
    index: u32,
    values: [f32; N],
) {
    let mut all = [0.0, 0.0, 0.0, 1.0];
    for (all, value) in all.iter_mut().zip(values) {
        *all = value;
    }
    let [x, y, z, w] = all;
    let plain = Plain::VertexAttrib4f { index, x, y, z, w };
    cx.with_webgl(this, |context| context.plain(plain));
}

/// `vertexAttrib`'s members but [`vertex_attrib_4f`], which OpenGL has as it is.
macro_rules! attribute_members {
    ([$($name:ident($($each:ident),*);)*] [$($list:ident[$count:literal];)*]) => {
        $(
            pub(crate) fn $name<'gc>(
                cx: &ApiCx<'_, 'gc>,
                this: Context<'gc>,
                index: u32,
                $($each: f32),*
            ) -> Result<(), ApiError> {
                set_attribute(cx, this, index, [$($each),*]);
                Ok(())
            }
        )*
        $(
            pub(crate) fn $list<'gc>(
                cx: &ApiCx<'_, 'gc>,
                this: Context<'gc>,
                index: u32,
                values: NumberVec<f32>,
            ) -> Result<(), ApiError> {
                match values.first_chunk::<$count>() {
                    Some(values) => set_attribute(cx, this, index, *values),
                    None => fail(cx, this, gl::INVALID_VALUE),
                }
                Ok(())
            }
        )*
    };
}

attribute_members! {
    [
        vertex_attrib_1f(x);
        vertex_attrib_2f(x, y);
        vertex_attrib_3f(x, y, z);
    ]
    [
        vertex_attrib_1fv[1];
        vertex_attrib_2fv[2];
        vertex_attrib_3fv[3];
        vertex_attrib_4fv[4];
    ]
}

// Uniforms.

/// `uniform`'s members, but for the matrices.
macro_rules! uniform_members {
    (
        [$($name:ident($($each:ident),*): $kind:ident of $number:ty;)*]
        [$($list:ident: $kind_of_list:ident of $number_of_list:ty;)*]
    ) => {
        $(
        pub(crate) fn $name<'gc>(
            cx: &ApiCx<'_, 'gc>,
            this: Context<'gc>,
            location: Option<Location<'gc>>,
            $($each: $number),*
        ) -> Result<(), ApiError> {
            set_uniform(cx, this, location, UniformKind::$kind, false, &[$($each),*]);
            Ok(())
        }
        )*
        $(
        pub(crate) fn $list<'gc>(
            cx: &ApiCx<'_, 'gc>,
            this: Context<'gc>,
            location: Option<Location<'gc>>,
            values: NumberVec<$number_of_list>,
        ) -> Result<(), ApiError> {
            set_uniform(cx, this, location, UniformKind::$kind_of_list, false, &values);
            Ok(())
        }
        )*
    };
}

uniform_members! {
    [
        uniform_1f(x): Float1 of f32;
        uniform_2f(x, y): Float2 of f32;
        uniform_3f(x, y, z): Float3 of f32;
        uniform_4f(x, y, z, w): Float4 of f32;
        uniform_1i(x): Int1 of i32;
        uniform_2i(x, y): Int2 of i32;
        uniform_3i(x, y, z): Int3 of i32;
        uniform_4i(x, y, z, w): Int4 of i32;
        uniform_1ui(x): Uint1 of u32;
        uniform_2ui(x, y): Uint2 of u32;
        uniform_3ui(x, y, z): Uint3 of u32;
        uniform_4ui(x, y, z, w): Uint4 of u32;
    ]
    [
        uniform_1fv: Float1 of f32;
        uniform_2fv: Float2 of f32;
        uniform_3fv: Float3 of f32;
        uniform_4fv: Float4 of f32;
        uniform_1iv: Int1 of i32;
        uniform_2iv: Int2 of i32;
        uniform_3iv: Int3 of i32;
        uniform_4iv: Int4 of i32;
    ]
}

/// The program that is drawn with has `values` at `location`, which a page may have none
/// of: a shader that doesn't use a uniform hasn't got it.
fn set_uniform<'gc, T: bytemuck::NoUninit>(
    cx: &ApiCx<'_, 'gc>,
    this: Context<'gc>,
    location: Option<Location<'gc>>,
    kind: UniformKind,
    is_transposed: bool,
    values: &[T],
) {
    if values.is_empty() {
        return fail(cx, this, gl::INVALID_VALUE);
    }
    let Some(location) = location else {
        return;
    };
    let at = cx
        .webgl_bound(this, WebGlBinding::Program)
        .and_then(|program| {
            let location = cx.webgl_uniform_location(location, program)?;
            Some((program_of(cx, program), location))
        });
    let Some((program, location)) = at else {
        return fail(cx, this, gl::INVALID_OPERATION);
    };
    cx.with_webgl(this, |context| {
        context.set_uniform(program, location, kind, is_transposed, values);
    });
}

macro_rules! matrix_members {
    ($($name:ident $kind:ident;)*) => {$(
        pub(crate) fn $name<'gc>(
            cx: &ApiCx<'_, 'gc>,
            this: Context<'gc>,
            location: Option<Location<'gc>>,
            is_transposed: bool,
            values: NumberVec<f32>,
        ) -> Result<(), ApiError> {
            set_uniform(cx, this, location, UniformKind::$kind, is_transposed, &values);
            Ok(())
        }
    )*};
}

matrix_members! {
    uniform_matrix_2fv Matrix2;
    uniform_matrix_3fv Matrix3;
    uniform_matrix_4fv Matrix4;
}

pub(crate) fn get_uniform_location<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Context<'gc>,
    object: Object<'gc>,
    name: &str,
) -> Result<Option<Location<'gc>>, ApiError> {
    let program = program_of(cx, object);
    let location = cx.with_webgl(this, |context| context.uniform_location(program, name));
    Ok(location.map(|location| cx.create_webgl_uniform_location(object, location)))
}

pub(crate) fn get_uniform<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Context<'gc>,
    object: Object<'gc>,
    location: Location<'gc>,
) -> Result<WebGlParameterRet<'gc>, ApiError> {
    let program = program_of(cx, object);
    let its = cx.webgl_uniform_location(location, object);
    let parameter = cx.with_webgl(this, |context| {
        if !context.may_use_program(program) {
            return Parameter::None;
        }
        let Some(location) = its else {
            context.fail(gl::INVALID_OPERATION);
            return Parameter::None;
        };
        context.uniform(program, location)
    });
    Ok(WebGlParameterRet::Value(parameter))
}

pub(crate) mod active_info {
    use super::{ActiveInfo, ApiCx, ApiError, DomStr, Gc, WebGlActiveInfo};

    fn info<'gc>(cx: &ApiCx<'_, 'gc>, this: Gc<'gc, WebGlActiveInfo>) -> &'gc ActiveInfo {
        cx.webgl_active_info(this)
    }

    pub(crate) fn size<'gc>(
        cx: &ApiCx<'_, 'gc>,
        this: Gc<'gc, WebGlActiveInfo>,
    ) -> Result<i32, ApiError> {
        Ok(info(cx, this).size)
    }

    pub(crate) fn kind<'gc>(
        cx: &ApiCx<'_, 'gc>,
        this: Gc<'gc, WebGlActiveInfo>,
    ) -> Result<u32, ApiError> {
        Ok(info(cx, this).kind)
    }

    pub(crate) fn name<'gc>(
        cx: &ApiCx<'_, 'gc>,
        this: Gc<'gc, WebGlActiveInfo>,
    ) -> Result<DomStr<'gc>, ApiError> {
        Ok(DomStr::fresh(info(cx, this).name.as_str().to_owned()))
    }
}

// Shaders.

pub(crate) fn create_shader<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Context<'gc>,
    kind: u32,
) -> Result<Option<Object<'gc>>, ApiError> {
    let shader = cx.with_webgl(this, |context| context.create_shader(kind));
    Ok(shader.map(|shader| cx.create_webgl_object(WebGlObjectKind::Shader(shader))))
}

pub(crate) fn delete_shader<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Context<'gc>,
    shader: Option<Object<'gc>>,
) -> Result<(), ApiError> {
    if let Some(shader) = shader {
        let shader = shader_of(cx, shader);
        cx.with_webgl(this, |context| context.delete_shader(shader));
    }
    Ok(())
}

pub(crate) fn is_shader<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Context<'gc>,
    shader: Option<Object<'gc>>,
) -> Result<bool, ApiError> {
    Ok(shader.is_some_and(|shader| {
        let shader = shader_of(cx, shader);
        cx.with_webgl(this, |context| context.is_shader(shader))
    }))
}

pub(crate) fn shader_source<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Context<'gc>,
    shader: Object<'gc>,
    source: &str,
) -> Result<(), ApiError> {
    let shader = shader_of(cx, shader);
    cx.with_webgl(this, |context| context.shader_source(shader, source));
    Ok(())
}

pub(crate) fn get_shader_source<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Context<'gc>,
    shader: Object<'gc>,
) -> Result<Option<DomStr<'gc>>, ApiError> {
    let shader = shader_of(cx, shader);
    let source = cx.with_webgl(this, |context| context.source_of_shader(shader));
    Ok(source.map(DomStr::fresh))
}

pub(crate) fn compile_shader<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Context<'gc>,
    shader: Object<'gc>,
) -> Result<(), ApiError> {
    let shader = shader_of(cx, shader);
    cx.with_webgl(this, |context| context.compile_shader(shader));
    Ok(())
}

pub(crate) fn get_shader_parameter<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Context<'gc>,
    shader: Object<'gc>,
    name: u32,
) -> Result<WebGlParameterRet<'gc>, ApiError> {
    let shader = shader_of(cx, shader);
    let parameter = cx.with_webgl(this, |context| context.shader_parameter(shader, name));
    Ok(WebGlParameterRet::Value(parameter))
}

pub(crate) fn get_shader_info_log<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Context<'gc>,
    shader: Object<'gc>,
) -> Result<Option<DomStr<'gc>>, ApiError> {
    let shader = shader_of(cx, shader);
    let log = cx.with_webgl(this, |context| {
        context.compiled(shader, |compiled| compiled.log.as_str().to_owned())
    });
    Ok(log.map(DomStr::fresh))
}

pub(crate) fn get_shader_precision_format<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Context<'gc>,
    shader: u32,
    precision: u32,
) -> Result<Option<Gc<'gc, WebGlShaderPrecisionFormat>>, ApiError> {
    let precision = cx.with_webgl(this, |context| context.shader_precision(shader, precision));
    Ok(precision.map(|precision| cx.create_webgl_shader_precision(precision)))
}

pub(crate) mod shader_precision {
    use super::{ApiCx, ApiError, Gc, WebGlShaderPrecisionFormat};

    type This<'gc> = Gc<'gc, WebGlShaderPrecisionFormat>;

    pub(crate) fn range_min<'gc>(cx: &ApiCx<'_, 'gc>, this: This<'gc>) -> Result<i32, ApiError> {
        Ok(cx.webgl_shader_precision(this).range_min)
    }

    pub(crate) fn range_max<'gc>(cx: &ApiCx<'_, 'gc>, this: This<'gc>) -> Result<i32, ApiError> {
        Ok(cx.webgl_shader_precision(this).range_max)
    }

    pub(crate) fn precision<'gc>(cx: &ApiCx<'_, 'gc>, this: This<'gc>) -> Result<i32, ApiError> {
        Ok(cx.webgl_shader_precision(this).precision)
    }
}

// Programs.

pub(crate) fn create_program<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Context<'gc>,
) -> Result<Object<'gc>, ApiError> {
    let program = cx.with_webgl(this, webgl::Context::create_program);
    Ok(cx.create_webgl_object(WebGlObjectKind::Program(program)))
}

pub(crate) fn delete_program<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Context<'gc>,
    program: Option<Object<'gc>>,
) -> Result<(), ApiError> {
    if let Some(object) = program {
        let program = program_of(cx, object);
        cx.with_webgl(this, |context| context.delete_program(program));
        release_shaders(cx, this, object);
    }
    Ok(())
}

/// Those of `program`, that of its vertices first.
fn shaders<'gc>(
    cx: &ApiCx<'_, 'gc>,
    program: Object<'gc>,
) -> impl Iterator<Item = Object<'gc>> + use<'gc> {
    [gl::VERTEX_SHADER, gl::FRAGMENT_SHADER]
        .map(|kind| cx.webgl_part(program, kind))
        .into_iter()
        .flatten()
}

/// `program` may be no more: its shaders aren't its then.
fn release_shaders<'gc>(cx: &ApiCx<'_, 'gc>, this: Context<'gc>, program: Object<'gc>) {
    if program_of(cx, program).is_gone() {
        for object in shaders(cx, program) {
            let shader = shader_of(cx, object);
            cx.set_webgl_part(program, shader.kind(), None);
            cx.with_webgl(this, |context| context.release_shader(shader));
        }
    }
}

pub(crate) fn is_program<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Context<'gc>,
    program: Option<Object<'gc>>,
) -> Result<bool, ApiError> {
    Ok(program.is_some_and(|program| {
        let program = program_of(cx, program);
        cx.with_webgl(this, |context| context.is_program(program))
    }))
}

pub(crate) fn attach_shader<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Context<'gc>,
    program_object: Object<'gc>,
    shader_object: Object<'gc>,
) -> Result<(), ApiError> {
    let program = program_of(cx, program_object);
    let shader = shader_of(cx, shader_object);
    let may_use = cx.with_webgl(this, |context| {
        context.may_use_program(program) && context.may_use_shader(shader)
    });
    if !may_use {
        return Ok(());
    }
    if cx.webgl_part(program_object, shader.kind()).is_none() {
        cx.set_webgl_part(program_object, shader.kind(), Some(shader_object));
        cx.with_webgl(this, |context| context.attach_shader(program, shader));
    } else {
        fail(cx, this, gl::INVALID_OPERATION);
    }
    Ok(())
}

pub(crate) fn detach_shader<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Context<'gc>,
    program_object: Object<'gc>,
    shader_object: Object<'gc>,
) -> Result<(), ApiError> {
    let program = program_of(cx, program_object);
    let shader = shader_of(cx, shader_object);
    let may_use = cx.with_webgl(this, |context| {
        context.may_use_program(program) && context.may_use_shader(shader)
    });
    if !may_use {
        return Ok(());
    }
    let its = cx.webgl_part(program_object, shader.kind());
    if its.is_some_and(|its| Gc::ptr_eq(its, shader_object)) {
        cx.set_webgl_part(program_object, shader.kind(), None);
        cx.with_webgl(this, |context| context.detach_shader(program, shader));
    } else {
        fail(cx, this, gl::INVALID_OPERATION);
    }
    Ok(())
}

pub(crate) fn get_attached_shaders<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Context<'gc>,
    object: Object<'gc>,
) -> Result<Option<Vec<Object<'gc>>>, ApiError> {
    let program = program_of(cx, object);
    let may_use = cx.with_webgl(this, |context| context.may_use_program(program));
    Ok(may_use.then(|| shaders(cx, object).collect()))
}

pub(crate) fn link_program<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Context<'gc>,
    program: Object<'gc>,
) -> Result<(), ApiError> {
    let program = program_of(cx, program);
    cx.with_webgl(this, |context| context.link_program(program));
    Ok(())
}

pub(crate) fn validate_program<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Context<'gc>,
    program: Object<'gc>,
) -> Result<(), ApiError> {
    let program = program_of(cx, program);
    cx.with_webgl(this, |context| context.validate_program(program));
    Ok(())
}

pub(crate) fn use_program<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Context<'gc>,
    object: Option<Object<'gc>>,
) -> Result<(), ApiError> {
    let before = cx.webgl_bound(this, WebGlBinding::Program);
    let [new, old] = [object, before].map(|object| object.map(|object| program_of(cx, object)));
    if cx.with_webgl(this, |context| context.use_program(new, old)) {
        cx.set_webgl_bound(this, WebGlBinding::Program, object);
        if let Some(before) = before {
            release_shaders(cx, this, before);
        }
    }
    Ok(())
}

pub(crate) fn get_program_parameter<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Context<'gc>,
    object: Object<'gc>,
    name: u32,
) -> Result<WebGlParameterRet<'gc>, ApiError> {
    let program = program_of(cx, object);
    let shaders = i32::try_from(shaders(cx, object).count()).unwrap_or(i32::MAX);
    let parameter = cx.with_webgl(this, |context| {
        context.program_parameter(program, name, shaders)
    });
    Ok(WebGlParameterRet::Value(parameter))
}

pub(crate) fn get_program_info_log<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Context<'gc>,
    program: Object<'gc>,
) -> Result<Option<DomStr<'gc>>, ApiError> {
    let program = program_of(cx, program);
    let log = cx.with_webgl(this, |context| {
        context.linked(program, |linked| linked.log.as_str().to_owned())
    });
    Ok(log.map(DomStr::fresh))
}

pub(crate) fn get_attrib_location<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Context<'gc>,
    program: Object<'gc>,
    name: &str,
) -> Result<i32, ApiError> {
    let program = program_of(cx, program);
    Ok(cx.with_webgl(this, |context| context.attribute_location(program, name)))
}

pub(crate) fn bind_attrib_location<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Context<'gc>,
    program: Object<'gc>,
    index: u32,
    name: &str,
) -> Result<(), ApiError> {
    let program = program_of(cx, program);
    cx.with_webgl(this, |context| {
        context.bind_attribute_location(program, index, name);
    });
    Ok(())
}

pub(crate) fn get_active_attrib<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Context<'gc>,
    program: Object<'gc>,
    index: u32,
) -> Result<Option<Gc<'gc, WebGlActiveInfo>>, ApiError> {
    let program = program_of(cx, program);
    let info = cx.with_webgl(this, |context| context.active_attribute(program, index));
    Ok(info.map(|info| cx.create_webgl_active_info(info)))
}

pub(crate) fn get_active_uniform<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Context<'gc>,
    program: Object<'gc>,
    index: u32,
) -> Result<Option<Gc<'gc, WebGlActiveInfo>>, ApiError> {
    let program = program_of(cx, program);
    let info = cx.with_webgl(this, |context| context.active_uniform(program, index));
    Ok(info.map(|info| cx.create_webgl_active_info(info)))
}

// Textures.

pub(crate) fn create_texture<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Context<'gc>,
) -> Result<Object<'gc>, ApiError> {
    let texture = cx.with_webgl(this, webgl::Context::create_texture);
    Ok(cx.create_webgl_object(WebGlObjectKind::Texture(texture)))
}

pub(crate) fn delete_texture<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Context<'gc>,
    texture: Option<Object<'gc>>,
) -> Result<(), ApiError> {
    if let Some(object) = texture {
        let texture = texture_of(cx, object);
        if cx.with_webgl(this, |context| context.delete_texture(texture)) {
            cx.unbind_webgl_object(this, object);
        }
    }
    Ok(())
}

pub(crate) fn is_texture<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Context<'gc>,
    texture: Option<Object<'gc>>,
) -> Result<bool, ApiError> {
    Ok(texture.is_some_and(|texture| {
        let texture = texture_of(cx, texture);
        cx.with_webgl(this, |context| context.is_texture(texture))
    }))
}

pub(crate) fn bind_texture<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Context<'gc>,
    target: u32,
    object: Option<Object<'gc>>,
) -> Result<(), ApiError> {
    let texture = object.map(|object| texture_of(cx, object));
    let unit = cx.with_webgl(this, |context| {
        let is_bound = context.bind_texture(target, texture);
        is_bound.then(|| context.active_unit())
    });
    if let Some(unit) = unit {
        let target = match target {
            gl::TEXTURE_2D => WebGlTextureTarget::Flat,
            _ => WebGlTextureTarget::Cube,
        };
        cx.set_webgl_texture(this, unit, target, object);
    }
    Ok(())
}

pub(crate) fn pixel_store_i<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Context<'gc>,
    name: u32,
    value: i32,
) -> Result<(), ApiError> {
    cx.with_webgl(this, |context| context.pixel_store(name, value));
    Ok(())
}

pub(crate) fn get_tex_parameter<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Context<'gc>,
    target: u32,
    name: u32,
) -> Result<WebGlParameterRet<'gc>, ApiError> {
    let parameter = cx.with_webgl(this, |context| context.tex_parameter(target, name));
    Ok(WebGlParameterRet::Value(parameter))
}

#[expect(clippy::too_many_arguments, reason = "WebGL's")]
pub(crate) fn tex_image_2d<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Context<'gc>,
    target: u32,
    level: i32,
    internal_format: i32,
    width: i32,
    height: i32,
    border: i32,
    format: u32,
    kind: u32,
    pixels: Option<(ArrayKind, Vec<u8>)>,
) -> Result<(), ApiError> {
    let image = Image {
        target,
        level,
        width,
        height,
        format,
        kind,
    };
    let pixels = pixels.as_ref().map(|(kind, bytes)| (*kind, &bytes[..]));
    cx.with_webgl(this, |context| {
        context.tex_image_2d(image, internal_format, border, pixels);
    });
    Ok(())
}

#[expect(clippy::too_many_arguments, reason = "WebGL's")]
pub(crate) fn tex_sub_image_2d<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Context<'gc>,
    target: u32,
    level: i32,
    x: i32,
    y: i32,
    width: i32,
    height: i32,
    format: u32,
    kind: u32,
    pixels: Option<(ArrayKind, Vec<u8>)>,
) -> Result<(), ApiError> {
    let image = Image {
        target,
        level,
        width,
        height,
        format,
        kind,
    };
    let pixels = pixels.as_ref().map(|(kind, bytes)| (*kind, &bytes[..]));
    cx.with_webgl(this, |context| {
        context.tex_sub_image_2d(image, [x, y], pixels)
    });
    Ok(())
}

#[expect(clippy::too_many_arguments, reason = "WebGL's")]
pub(crate) fn tex_image_2d_of<'gc, O: OpFront>(
    op: &mut O,
    cx: &ApiCx<'_, 'gc>,
    this: Context<'gc>,
    target: u32,
    level: i32,
    internal_format: i32,
    format: u32,
    kind: u32,
    source: ImageBitmapSourceParam<'gc>,
) -> Result<(), ApiError> {
    let image = Image {
        target,
        level,
        width: 0,
        height: 0,
        format,
        kind,
    };
    let internal = Some(internal_format);
    with_source(
        op,
        cx,
        this,
        image,
        internal,
        source,
        |context, image, source| {
            context.tex_image_2d_of(image, internal_format, source);
        },
    )
}

#[expect(clippy::too_many_arguments, reason = "WebGL's")]
pub(crate) fn tex_sub_image_2d_of<'gc, O: OpFront>(
    op: &mut O,
    cx: &ApiCx<'_, 'gc>,
    this: Context<'gc>,
    target: u32,
    level: i32,
    x: i32,
    y: i32,
    format: u32,
    kind: u32,
    source: ImageBitmapSourceParam<'gc>,
) -> Result<(), ApiError> {
    let image = Image {
        target,
        level,
        width: 0,
        height: 0,
        format,
        kind,
    };
    with_source(
        op,
        cx,
        this,
        image,
        None,
        source,
        |context, image, source| {
            context.tex_sub_image_2d_of(image, [x, y], source);
        },
    )
}

/// `f` with `source` as a texture is to have it, and `image` of its size: unless there is
/// something wrong, or nothing in it yet.
fn with_source<'gc, O: OpFront>(
    op: &mut O,
    cx: &ApiCx<'_, 'gc>,
    this: Context<'gc>,
    image: Image,
    internal_format: Option<i32>,
    source: ImageBitmapSourceParam<'gc>,
    f: impl FnOnce(&mut webgl::Context, Image, Source<'_>),
) -> Result<(), ApiError> {
    if cx.with_webgl(this, |context| context.is_lost()) {
        return Ok(());
    }
    let video = match source {
        ImageBitmapSourceParam::Node(node) if cx.is_video(node) => Some(cx.video_size(node)),
        _ => None,
    };
    let mut data = match crate::canvas::snapshot_bitmap_source(op, cx, source) {
        Ok(data) => data,
        Err(_) => {
            // A video that has no picture yet leaves the texture as it is, in Blink.
            if video.flatten().is_none_or(|size| size.is_empty()) {
                fail(cx, this, gl::INVALID_VALUE);
            }
            return Ok(());
        }
    };
    if !data.origin_clean() {
        let message = match source {
            ImageBitmapSourceParam::ImageBitmap(_) => {
                "The ImageBitmap contains cross-origin data, and may not be loaded."
            }
            _ if video.is_some() => {
                "The video element contains cross-origin data, and may not be loaded."
            }
            ImageBitmapSourceParam::Node(node) if cx.is_img(node) => {
                "The image element contains cross-origin data, and may not be loaded."
            }
            _ => "Tainted canvases may not be loaded.",
        };
        return Err(ApiError::Dom(DomException {
            name: ExceptionName::Security,
            message: message.into(),
        }));
    }
    let Image {
        target,
        format,
        kind,
        ..
    } = image;
    let unpack = cx.with_webgl(this, |context| {
        context.takes_source(target, internal_format, format, kind)
    });
    let Some(mut unpack) = unpack else {
        return Ok(());
    };
    // Taking its pixels is when that may be found out.
    if let ImageBitmapSourceParam::Node(node) = source
        && let Some(other) = cx.webgl_context(node)
        && cx.with_webgl(other, |context| context.is_lost())
    {
        fail(cx, this, gl::INVALID_OPERATION);
        return Ok(());
    }
    if let ImageBitmapSourceData::Pixels { premultiplied, .. } = &mut data {
        if let ImageBitmapSourceParam::ImageBitmap(_) = source {
            // It is as its page had it made.
            unpack = Unpack {
                is_flipped: false,
                is_premultiplied: *premultiplied,
            };
        } else if video.is_some() {
            // No picture has alpha: it is the same either way.
            *premultiplied = unpack.is_premultiplied;
        }
    }
    let options = ImageBitmapOptions {
        premultiply_alpha: if unpack.is_premultiplied {
            PremultiplyAlpha::Premultiply
        } else {
            PremultiplyAlpha::None
        },
        ..Default::default()
    };
    let document = cx.node_id(cx.document_of(cx.webgl_canvas(this)));
    let bitmap = cx.lend_frame_layout(Some(document), |layout| layout.image_bitmap(data, options));
    let bitmap = bitmap.flatten();
    let pixels = bitmap.as_ref().and_then(|bitmap| {
        let (width, height) = bitmap.size;
        let side = |side| i32::try_from(side).ok();
        Some((side(width)?, side(height)?, bitmap.image.pixels()?))
    });
    let Some((width, height, pixels)) = pixels else {
        fail(cx, this, gl::INVALID_VALUE);
        return Ok(());
    };
    let image = Image {
        width,
        height,
        ..image
    };
    let source = Source {
        pixels: &pixels,
        is_flipped: unpack.is_flipped,
    };
    cx.with_webgl(this, |context| f(context, image, source));
    Ok(())
}

/// What `canvas`'s WebGL context has on it, which the next frame would show, once the GPU
/// process has drawn it (Blink's `WebGLRenderingContextBase::GetImage`), and what its alpha
/// is. None if it has no such context, or nothing any more: it is lost.
pub(crate) fn canvas_image<'gc>(
    cx: &ApiCx<'_, 'gc>,
    canvas: NodeRef<'gc>,
) -> Option<(gfx::ImageData, AlphaType)> {
    let context = cx.webgl_context(canvas)?;
    cx.with_webgl(context, |context| {
        let alpha = match context.attributes()? {
            Attributes { alpha: false, .. } => AlphaType::Opaque,
            Attributes {
                premultiplied_alpha: true,
                ..
            } => AlphaType::Premultiplied,
            _ => AlphaType::Unpremultiplied,
        };
        let size = context.size();
        let pixels = context.read_canvas()?;
        Some((gfx::ImageData::decoded(size, pixels), alpha))
    })
}

#[expect(clippy::too_many_arguments, reason = "WebGL's")]
pub(crate) fn copy_tex_image_2d<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Context<'gc>,
    target: u32,
    level: i32,
    internal_format: u32,
    x: i32,
    y: i32,
    width: i32,
    height: i32,
    border: i32,
) -> Result<(), ApiError> {
    cx.with_webgl(this, |context| {
        context.copy_tex_image_2d(target, level, internal_format, x, y, width, height, border);
    });
    Ok(())
}

#[expect(clippy::too_many_arguments, reason = "WebGL's")]
pub(crate) fn copy_tex_sub_image_2d<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Context<'gc>,
    target: u32,
    level: i32,
    to_x: i32,
    to_y: i32,
    x: i32,
    y: i32,
    width: i32,
    height: i32,
) -> Result<(), ApiError> {
    cx.with_webgl(this, |context| {
        context.copy_tex_sub_image_2d(target, level, to_x, to_y, x, y, width, height);
    });
    Ok(())
}

// What is drawn to instead of the canvas, and reading what is drawn.

pub(crate) fn create_framebuffer<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Context<'gc>,
) -> Result<Object<'gc>, ApiError> {
    let framebuffer = cx.with_webgl(this, webgl::Context::create_framebuffer);
    Ok(cx.create_webgl_object(WebGlObjectKind::Framebuffer(framebuffer)))
}

pub(crate) fn delete_framebuffer<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Context<'gc>,
    framebuffer: Option<Object<'gc>>,
) -> Result<(), ApiError> {
    if let Some(object) = framebuffer {
        let framebuffer = framebuffer_of(cx, object);
        if cx.with_webgl(this, |context| context.delete_framebuffer(framebuffer)) {
            cx.unbind_webgl_object(this, object);
        }
    }
    Ok(())
}

pub(crate) fn is_framebuffer<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Context<'gc>,
    framebuffer: Option<Object<'gc>>,
) -> Result<bool, ApiError> {
    Ok(framebuffer.is_some_and(|framebuffer| {
        let framebuffer = framebuffer_of(cx, framebuffer);
        cx.with_webgl(this, |context| context.is_framebuffer(framebuffer))
    }))
}

pub(crate) fn bind_framebuffer<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Context<'gc>,
    target: u32,
    object: Option<Object<'gc>>,
) -> Result<(), ApiError> {
    let framebuffer = object.map(|object| framebuffer_of(cx, object));
    if cx.with_webgl(this, |context| {
        context.bind_framebuffer(target, framebuffer)
    }) {
        cx.set_webgl_bound(this, WebGlBinding::Framebuffer, object);
    }
    Ok(())
}

pub(crate) fn check_framebuffer_status<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Context<'gc>,
    target: u32,
) -> Result<u32, ApiError> {
    Ok(cx.with_webgl(this, |context| context.framebuffer_status(target)))
}

pub(crate) fn framebuffer_renderbuffer<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Context<'gc>,
    target: u32,
    attachment: u32,
    renderbuffer_target: u32,
    object: Option<Object<'gc>>,
) -> Result<(), ApiError> {
    let renderbuffer = object.map(|object| renderbuffer_of(cx, object));
    let is_attached = cx.with_webgl(this, |context| {
        context.framebuffer_renderbuffer(target, attachment, renderbuffer_target, renderbuffer)
    });
    if is_attached {
        attach(cx, this, attachment, object);
    }
    Ok(())
}

pub(crate) fn framebuffer_texture_2d<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Context<'gc>,
    target: u32,
    attachment: u32,
    texture_target: u32,
    object: Option<Object<'gc>>,
    level: i32,
) -> Result<(), ApiError> {
    let texture = object.map(|object| texture_of(cx, object));
    let is_attached = cx.with_webgl(this, |context| {
        context.framebuffer_texture_2d(target, attachment, texture_target, texture, level)
    });
    if is_attached {
        attach(cx, this, attachment, object);
    }
    Ok(())
}

/// The framebuffer that is bound has `object` at `attachment`.
fn attach<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Context<'gc>,
    attachment: u32,
    object: Option<Object<'gc>>,
) {
    if let Some(framebuffer) = cx.webgl_bound(this, WebGlBinding::Framebuffer) {
        cx.set_webgl_part(framebuffer, attachment, object);
    }
}

pub(crate) fn get_framebuffer_attachment_parameter<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Context<'gc>,
    target: u32,
    attachment: u32,
    name: u32,
) -> Result<WebGlParameterRet<'gc>, ApiError> {
    if !cx.with_webgl(this, |context| {
        context.may_ask_of_attachment(target, attachment)
    }) {
        return Ok(WebGlParameterRet::Value(Parameter::None));
    }
    let framebuffer = cx.webgl_bound(this, WebGlBinding::Framebuffer);
    let object = framebuffer.and_then(|framebuffer| cx.webgl_part(framebuffer, attachment));
    if let Some(object) = object
        && name == gl::FRAMEBUFFER_ATTACHMENT_OBJECT_NAME
    {
        return Ok(WebGlParameterRet::Object(object));
    }
    let is_texture =
        object.map(|object| matches!(cx.webgl_object_kind(object), WebGlObjectKind::Texture(_)));
    let parameter = cx.with_webgl(this, |context| {
        context.attachment_parameter(attachment, name, is_texture)
    });
    Ok(WebGlParameterRet::Value(parameter))
}

pub(crate) fn create_renderbuffer<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Context<'gc>,
) -> Result<Object<'gc>, ApiError> {
    let renderbuffer = cx.with_webgl(this, webgl::Context::create_renderbuffer);
    Ok(cx.create_webgl_object(WebGlObjectKind::Renderbuffer(renderbuffer)))
}

pub(crate) fn delete_renderbuffer<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Context<'gc>,
    renderbuffer: Option<Object<'gc>>,
) -> Result<(), ApiError> {
    if let Some(object) = renderbuffer {
        let renderbuffer = renderbuffer_of(cx, object);
        if cx.with_webgl(this, |context| context.delete_renderbuffer(renderbuffer)) {
            cx.unbind_webgl_object(this, object);
        }
    }
    Ok(())
}

pub(crate) fn is_renderbuffer<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Context<'gc>,
    renderbuffer: Option<Object<'gc>>,
) -> Result<bool, ApiError> {
    Ok(renderbuffer.is_some_and(|renderbuffer| {
        let renderbuffer = renderbuffer_of(cx, renderbuffer);
        cx.with_webgl(this, |context| context.is_renderbuffer(renderbuffer))
    }))
}

pub(crate) fn bind_renderbuffer<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Context<'gc>,
    target: u32,
    object: Option<Object<'gc>>,
) -> Result<(), ApiError> {
    let renderbuffer = object.map(|object| renderbuffer_of(cx, object));
    if cx.with_webgl(this, |context| {
        context.bind_renderbuffer(target, renderbuffer)
    }) {
        cx.set_webgl_bound(this, WebGlBinding::Renderbuffer, object);
    }
    Ok(())
}

pub(crate) fn get_renderbuffer_parameter<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Context<'gc>,
    target: u32,
    name: u32,
) -> Result<WebGlParameterRet<'gc>, ApiError> {
    let parameter = cx.with_webgl(this, |context| context.renderbuffer_parameter(target, name));
    Ok(WebGlParameterRet::Value(parameter))
}

#[expect(clippy::too_many_arguments, reason = "WebGL's")]
pub(crate) fn read_pixels<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Context<'gc>,
    x: i32,
    y: i32,
    width: i32,
    height: i32,
    format: u32,
    kind: u32,
    array: Option<(ArrayKind, usize)>,
) -> Result<Vec<ReadBack>, ApiError> {
    let area = Area {
        x,
        y,
        width,
        height,
        format,
        kind,
    };
    Ok(cx.with_webgl(this, |context| context.read_pixels(area, array)))
}
