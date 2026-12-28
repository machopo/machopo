//! `WebGLRenderingContext` and what it makes (WebGL's specification, over OpenGL ES'), over
//! `dom`'s context and the `webgl` crate's data. What a member draws goes to the GPU
//! process at the end of the task; what it asks is waited for, if it isn't known here.

use dom::{NodeRef, WebGlBufferTarget, WebGlObject, WebGlObjectKind, WebGlRenderingContext};
use elise::Gc;
use gfx::Size;
use webgl::gl;
use webgl::object::{Buffer, Program, Shader};
use webgl::{Attributes, Command, Parameter, Plain, PowerPreference, WebGlVersion};

use crate::interfaces::{CanvasContextCreationAttributes, WebGLContextAttributes};
use crate::typed::{BufferDataSource, WebGlParameterRet};
use crate::{ApiCx, ApiError, DomStr};

type Context<'gc> = Gc<'gc, WebGlRenderingContext>;
type Object<'gc> = Gc<'gc, WebGlObject>;

/// `canvas`'s context, or a new one for `options`. None if there can't be one: there is
/// no GPU process that draws WebGL, or it can't.
pub(crate) fn context_of<'gc>(
    cx: &ApiCx<'_, 'gc>,
    canvas: NodeRef<'gc>,
    options: Option<&CanvasContextCreationAttributes>,
) -> Result<Option<Context<'gc>>, ApiError> {
    let attributes = attributes(options.unwrap_or(&CanvasContextCreationAttributes::default()))?;
    if let Some(context) = cx.webgl_context(canvas) {
        return Ok(Some(context));
    }
    let (width, height) = cx.canvas_size(canvas);
    let size = Size::new(width, height);
    let version = WebGlVersion::One;
    let buffer = attributes.drawing_buffer();
    let document = cx.node_id(cx.document_of(canvas));
    let gpu = cx.lend_frame_layout(Some(document), |layout| {
        layout.create_webgl_context(version, size, buffer)
    });
    Ok(gpu.flatten().map(|(gpu, created)| {
        let context = webgl::Context::new(gpu, version, created, attributes, size);
        cx.create_webgl_context(canvas, context)
    }))
}

fn attributes(options: &CanvasContextCreationAttributes) -> Result<Attributes, ApiError> {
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

fn buffer_of<'gc>(cx: &ApiCx<'_, 'gc>, object: Object<'gc>) -> &'gc Buffer {
    match cx.webgl_object_kind(object) {
        WebGlObjectKind::Buffer(buffer) => buffer,
        _ => unreachable!("{CHECKED}"),
    }
}

fn shader_of<'gc>(cx: &ApiCx<'_, 'gc>, object: Object<'gc>) -> &'gc Shader {
    match cx.webgl_object_kind(object) {
        WebGlObjectKind::Shader(shader) => shader,
        _ => unreachable!("{CHECKED}"),
    }
}

fn program_of<'gc>(cx: &ApiCx<'_, 'gc>, object: Object<'gc>) -> &'gc Program {
    match cx.webgl_object_kind(object) {
        WebGlObjectKind::Program(program) => program,
        _ => unreachable!("{CHECKED}"),
    }
}

fn run<'gc>(cx: &ApiCx<'_, 'gc>, this: Context<'gc>, command: &Command<'_>) {
    cx.with_webgl(this, |context| context.run(command));
}

/// As [`run`], a command that may draw on the canvas: the page's next frame shows it.
fn draw<'gc>(cx: &ApiCx<'_, 'gc>, this: Context<'gc>, command: &Command<'_>) {
    run(cx, this, command);
    cx.webgl_drew(this);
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

/// There are none yet.
pub(crate) fn get_supported_extensions<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Context<'gc>,
) -> Result<Option<Vec<dom::DomString>>, ApiError> {
    let is_lost = cx.with_webgl(this, |context| context.is_lost());
    Ok((!is_lost).then(Vec::new))
}

pub(crate) fn get_extension<'gc>(
    _: &ApiCx<'_, 'gc>,
    _: Context<'gc>,
    _name: &str,
) -> Result<(), ApiError> {
    Ok(())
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
        gl::ARRAY_BUFFER_BINDING => cx.webgl_buffer(this, WebGlBufferTarget::Array),
        gl::ELEMENT_ARRAY_BUFFER_BINDING => cx.webgl_buffer(this, WebGlBufferTarget::ElementArray),
        gl::CURRENT_PROGRAM => cx.webgl_program(this),
        _ => {
            let parameter = cx.with_webgl(this, |context| context.parameter(name));
            return Ok(WebGlParameterRet::Value(parameter));
        }
    };
    let is_lost = cx.with_webgl(this, |context| context.is_lost());
    let bound = bound.filter(|_| !is_lost);
    Ok(bound.map_or(
        WebGlParameterRet::Value(Parameter::None),
        WebGlParameterRet::Object,
    ))
}

pub(crate) fn is_enabled<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Context<'gc>,
    capability: u32,
) -> Result<bool, ApiError> {
    Ok(cx.with_webgl(this, |context| context.is_enabled(capability)))
}

/// The members that take numbers and have OpenGL ES' function called with them.
macro_rules! plain_members {
    ($($name:ident = $function:ident($($argument:ident: $kind:ty),*);)*) => {$(
        pub(crate) fn $function<'gc>(
            cx: &ApiCx<'_, 'gc>,
            this: Context<'gc>,
            $($argument: $kind),*
        ) -> Result<(), ApiError> {
            let plain = Plain::$name { $($argument),* };
            cx.with_webgl(this, |context| context.plain(plain));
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

// Buffers, and how a vertex shader reads them.

pub(crate) fn create_buffer<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Context<'gc>,
) -> Result<Option<Object<'gc>>, ApiError> {
    let buffer = cx.with_webgl(this, webgl::Context::create_buffer);
    Ok(buffer.map(|buffer| cx.create_webgl_object(WebGlObjectKind::Buffer(buffer))))
}

pub(crate) fn delete_buffer<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Context<'gc>,
    buffer: Option<Object<'gc>>,
) -> Result<(), ApiError> {
    if let Some(object) = buffer {
        let buffer = buffer_of(cx, object);
        if cx.with_webgl(this, |context| context.delete_buffer(buffer)) {
            cx.unbind_webgl_buffer(this, object);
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
    if cx.with_webgl(this, |context| context.bind_buffer(target, buffer)) {
        let target = match target {
            gl::ARRAY_BUFFER => WebGlBufferTarget::Array,
            _ => WebGlBufferTarget::ElementArray,
        };
        cx.set_webgl_buffer(this, target, object);
    }
    Ok(())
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
    let buffer = cx.webgl_buffer(this, WebGlBufferTarget::Array);
    // OpenGL would take it for an address.
    if buffer.is_none() && offset != 0 {
        fail(cx, this, gl::INVALID_OPERATION);
        return Ok(());
    }
    if offset < 0 || !cx.set_webgl_attribute(this, index, buffer) {
        fail(cx, this, gl::INVALID_VALUE);
        return Ok(());
    }
    let command = Command::VertexAttribPointer {
        index,
        size,
        kind,
        normalized,
        stride,
        offset,
    };
    run(cx, this, &command);
    Ok(())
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

// Programs.

pub(crate) fn create_program<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Context<'gc>,
) -> Result<Option<Object<'gc>>, ApiError> {
    let program = cx.with_webgl(this, webgl::Context::create_program);
    Ok(program.map(|program| cx.create_webgl_object(WebGlObjectKind::Program(program))))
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

/// `program` may be no more: its shaders aren't its then.
fn release_shaders<'gc>(cx: &ApiCx<'_, 'gc>, this: Context<'gc>, program: Object<'gc>) {
    if program_of(cx, program).is_gone() {
        for shader in cx.take_webgl_shaders(program) {
            let shader = shader_of(cx, shader);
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
    if cx.add_webgl_shader(program_object, shader_object) {
        cx.with_webgl(this, |context| context.attach_shader(program, shader));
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
    Ok(may_use.then(|| cx.webgl_shaders(object).collect()))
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

pub(crate) fn use_program<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Context<'gc>,
    object: Option<Object<'gc>>,
) -> Result<(), ApiError> {
    let before = cx.webgl_program(this);
    let [new, old] = [object, before].map(|object| object.map(|object| program_of(cx, object)));
    if cx.with_webgl(this, |context| context.use_program(new, old)) {
        cx.set_webgl_program(this, object);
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
    let shaders = i32::try_from(cx.webgl_shaders(object).count()).unwrap_or(i32::MAX);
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
