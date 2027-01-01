mod awaited;
mod buffer;
mod extension;
mod extension_2;
mod feedback;
mod framebuffer;
mod framebuffer_2;
mod local_storage;
mod loss;
mod program;
mod source;
mod texture;
mod uniform_buffer;
mod volume;
mod webgl2;

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, MutexGuard};

use protocol::BoundedVec;
use protocol::webgl::{
    ActiveInfo, Awaited, BufferId, BytesOf, Log, MAX_DATA_BYTES, MAX_READ_BYTES, Numbers, PixelsOf,
    ProgramId, Texels, Text, UniformBlock, UniformPlace, WebGlContextId, commands,
};

use super::*;
use crate::object::{Buffer, Program, Shader};

/// What the GPU process was told, each command as text, and what it answers.
#[derive(Debug, Default)]
struct Process {
    /// By the batch.
    told: Vec<Vec<String>>,
    asked: Vec<String>,
    errors: Vec<u32>,
    /// What there is of each name that is asked for.
    integers: Vec<i32>,
    floats: Vec<f32>,
    /// What a program has: by its name, its type, how many of it there are, and where.
    uniforms: Vec<(&'static str, u32, i32, i32)>,
    places: Vec<UniformPlace>,
    blocks: Vec<UniformBlock>,
    /// What its vertex shader writes to buffers, by the name and the type, and how.
    varyings: Vec<(&'static str, u32)>,
    varyings_mode: u32,
    /// What the GPU is done with, and what came of that.
    done: Vec<(Awaited, u32)>,
    /// What is in the buffer that is read.
    buffer: Vec<u8>,
    fails_to_compile: bool,
    /// Whether what it compiles and links is there yet.
    is_done: bool,
    /// How large what is drawn to is, if its pixels can be read.
    drawn: Option<[i32; 2]>,
    loss: Option<Loss>,
    is_behind: bool,
    /// How many times the GPU was to begin.
    submitted: u32,
    /// The images that are videos' pictures or canvases' which it has.
    on_gpu: Vec<u64>,
    /// Whether it has lost those that it gave of the canvas, if it has room for any.
    snapshots: Option<Arc<AtomicBool>>,
}

struct Snapshot(Arc<AtomicBool>);

impl gfx::TextureBacking for Snapshot {
    fn read(&self) -> Option<Vec<u8>> {
        None
    }

    fn is_lost(&self) -> bool {
        self.0.load(Ordering::Relaxed)
    }
}

/// Those that a command has as bytes.
fn numbers(bytes: &[u8]) -> impl Iterator<Item = u32> {
    let of_each = bytes.as_chunks().0.iter();
    of_each.map(|number| u32::from_ne_bytes(*number))
}

/// A page's pixels as text: how many bytes, and the first and the last, if they are many.
fn seen(data: &[u8]) -> String {
    match data {
        [first, .., last] if data.len() > 64 => {
            format!("{} from {first} to {last}", data.len())
        }
        _ => format!("{data:?}"),
    }
}

fn seen_texels(texels: Texels<'_>) -> String {
    match texels {
        Texels::Here(data) => seen(&data),
        other => format!("{other:?}"),
    }
}

fn seen_blocks(blocks: protocol::webgl::Blocks<'_>) -> String {
    match blocks {
        protocol::webgl::Blocks::Here(data) => seen(&data),
        other => format!("{other:?}"),
    }
}

/// A page's array of a kind, from where it means on.
impl Array for (ArrayKind, &[u8]) {
    fn kind(&self) -> ArrayKind {
        self.0
    }

    fn size(&self) -> Option<usize> {
        Some(self.1.len())
    }

    fn lend<T>(self, len: usize, f: impl FnOnce(&[u8]) -> T) -> Option<T> {
        self.1.get(..len).map(f)
    }
}

/// `pixels` in such an array, or none.
fn in_array(pixels: Option<(ArrayKind, &[u8])>) -> Pixels<(ArrayKind, &[u8])> {
    pixels.map_or(Pixels::None, Pixels::In)
}

fn in_blocks(blocks: &[u8]) -> Blocks<(ArrayKind, &[u8])> {
    Blocks::In((ArrayKind::Other, blocks))
}

/// Pixels of a texture without layers.
const fn flat(target: u32, level: i32, width: i32, height: i32) -> Place {
    Place {
        target,
        level,
        size: [width, height, 1],
        is_deep: false,
    }
}

const fn to_all(internal_format: i32) -> By {
    By::TexImage {
        internal_format,
        border: 0,
    }
}

const fn from(x: i32, y: i32) -> By {
    By::TexSubImage { at: [x, y, 0] }
}

/// The byte that a pixel has as its `index`th.
fn pixel(x: i32, y: i32, index: i32) -> u8 {
    (x * 100 + y * 10 + index) as u8
}

/// Those of `which` that are within `size`, as ANGLE has them: it leaves the others as they
/// are.
fn pixels(which: PixelsOf, size: Option<[i32; 2]>) -> protocol::webgl::Pixels {
    let bytes = usize::try_from(which.bytes).unwrap();
    let mut read = protocol::webgl::Pixels {
        columns: 0,
        rows: 0,
        bytes: BoundedBigBuffer::try_new(vec![0xEE; bytes]).unwrap(),
    };
    let Some([columns, rows]) = size else {
        return read;
    };
    assert!(which.x >= 0 && which.y >= 0 && which.width >= 0 && which.height >= 0);
    let columns = which.width.min(columns - which.x).max(0);
    let rows = which.height.min(rows - which.y).max(0);
    if which.width * which.height > 0 {
        let of_pixel = which.bytes as i32 / (which.width * which.height);
        let mut all = read.bytes.to_vec();
        for (at, byte) in all.iter_mut().enumerate() {
            let (at, index) = (at as i32 / of_pixel, at as i32 % of_pixel);
            let (x, y) = (at % which.width, at / which.width);
            if x < columns && y < rows {
                *byte = pixel(which.x + x, which.y + y, index);
            }
        }
        read.bytes = BoundedBigBuffer::try_new(all).unwrap();
    }
    protocol::webgl::Pixels {
        columns: columns as u32,
        rows: rows as u32,
        ..read
    }
}

fn active((name, kind, size, location): (&str, u32, i32, i32)) -> ActiveInfo {
    ActiveInfo {
        name: protocol::BoundedString::try_new(name).unwrap(),
        kind,
        size,
        location,
    }
}

#[derive(Clone, Debug, Default)]
struct Fake(Arc<Mutex<Process>>);

impl Presented for Fake {
    fn context(&self) -> WebGlContextId {
        PICTURE.context
    }

    fn read(&self, _: u32) -> Option<PresentedRows> {
        None
    }
}

impl Fake {
    fn process(&self) -> MutexGuard<'_, Process> {
        self.0.lock().unwrap()
    }

    /// What it was told since the last time.
    fn told(&self) -> Vec<String> {
        std::mem::take(&mut self.process().told).concat()
    }
}

impl Gpu for Fake {
    fn run(&self, batch: BoundedBigBuffer<MAX_BATCH_BYTES>) {
        let of_batch = commands(&batch).map(|command| match command.unwrap() {
            Command::BufferDataFrom { data, .. } => format!("BufferDataFrom {}", data.len()),
            Command::BufferSubData { offset, data, .. } => {
                format!("BufferSubData {offset} {}", data.len())
            }
            Command::BlocksBefore(blocks) => format!("BlocksBefore {}", seen(&blocks)),
            Command::VideoRows {
                size,
                plane,
                row,
                samples,
            } => {
                let Size { width, height } = size;
                format!("{width}x{height} {plane} from {row}: {}", seen(&samples))
            }
            Command::CompressedTexImage {
                level,
                internal_format,
                size,
                border,
                blocks,
                ..
            } => {
                let blocks = seen_blocks(blocks);
                format!(
                    "CompressedTexImage {level} {internal_format:#x} {size:?} {border} {blocks}"
                )
            }
            Command::CompressedTexSubImage {
                level,
                at,
                size,
                format,
                blocks,
                ..
            } => {
                let blocks = seen_blocks(blocks);
                format!("CompressedTexSubImage {level} {at:?} {size:?} {format:#x} {blocks}")
            }
            Command::TransformFeedbackVaryings {
                program,
                names,
                mode,
            } => {
                let names = str::from_utf8(&names).unwrap();
                format!("TransformFeedbackVaryings {program:?} {names:?} {mode:#x}")
            }
            Command::MultiDraw {
                mode,
                kind,
                is_instanced,
                draws,
            } => {
                let draws: Vec<i32> = numbers(&draws).map(u32::cast_signed).collect();
                format!("MultiDraw {mode} {kind:?} {is_instanced} {draws:?}")
            }
            Command::DrawBuffers { buffers } => {
                let buffers: Vec<u32> = numbers(&buffers).collect();
                format!("DrawBuffers {buffers:x?}")
            }
            Command::TexImage {
                part, size, pixels, ..
            } => {
                let pixels = seen_texels(pixels);
                format!("TexImage {part:?} {size:?} {pixels}")
            }
            Command::TexSubImage {
                part,
                at,
                size,
                pixels,
                ..
            } => {
                let pixels = seen_texels(pixels);
                format!("TexSubImage {part:?} {at:?} {size:?} {pixels}")
            }
            command => format!("{command:?}"),
        });
        let of_batch = of_batch.collect();
        self.process().told.push(of_batch);
    }

    fn show(&self) -> Option<WebGlPictureId> {
        let mut process = self.process();
        process.asked.push("show".into());
        process.loss.is_none().then_some(PICTURE)
    }

    fn present(&self) -> Option<()> {
        let mut process = self.process();
        process.asked.push("present".into());
        process.loss.is_none().then_some(())
    }

    fn snapshot(&self, size: Size) -> Option<ImageData> {
        let mut process = self.process();
        process.asked.push(format!("snapshot {size:?}"));
        let is_lost = Arc::clone(process.snapshots.as_ref()?);
        Some(ImageData::on_gpu(size, Snapshot(is_lost)))
    }

    fn submit(&self) {
        self.process().submitted += 1;
    }

    fn video(&self, image: &ImageData, conversion: VideoConversion) -> bool {
        let mut process = self.process();
        let is_there = process.on_gpu.contains(&image.id);
        let told = format!("video {is_there} {conversion:?}");
        process.told.push(vec![told]);
        is_there
    }

    fn canvas(&self, image: &ImageData, conversion: CanvasConversion) -> bool {
        let mut process = self.process();
        let is_there = process.on_gpu.contains(&image.id);
        let told = format!("canvas {is_there} {conversion:?}");
        process.told.push(vec![told]);
        is_there
    }

    fn presented(&self) -> Arc<dyn Presented> {
        Arc::new(self.clone())
    }

    fn is_behind(&self) -> bool {
        self.process().is_behind
    }

    fn ask(&self, question: Question) -> Option<Answer> {
        let mut process = self.process();
        process.asked.push(format!("{question:?}"));
        if process.loss.is_some() {
            return None;
        }
        let is_ok = !process.fails_to_compile;
        Some(match question {
            Question::Error => Answer::Error(process.errors.pop().unwrap_or(gl::NO_ERROR)),
            Question::Integers(_) | Question::FragDataLocation { .. } => {
                Answer::Integers(BoundedVec::try_new(process.integers.clone()).unwrap())
            }
            Question::Floats(_) => {
                Answer::Floats(BoundedVec::try_new(process.floats.clone()).unwrap())
            }
            Question::Pixels(which) | Question::CanvasPixels(which) => {
                Answer::Pixels(pixels(which, process.drawn))
            }
            Question::IsEnabled(capability) => Answer::IsEnabled(capability == gl::BLEND),
            Question::IsCompiled(_) | Question::IsLinked(_) => Answer::IsDone(process.is_done),
            Question::Text(which) => Answer::Text(Text::new(&format!("{which:?}"))),
            Question::Compiled(_) => Answer::Compiled(Compiled {
                is_ok,
                log: Log::new("said"),
            }),
            Question::Linked(_) => {
                let attribute = active(("at", gl::FLOAT_VEC2, 1, 3));
                let uniforms = process.uniforms.iter().copied().map(active).collect();
                let varyings = process.varyings.iter();
                let varyings = varyings.map(|(name, kind)| active((name, *kind, 1, -1)));
                Answer::Linked(Linked {
                    is_ok,
                    is_valid: is_ok,
                    log: Log::default(),
                    attributes: BoundedVec::try_new(vec![attribute]).unwrap(),
                    uniforms: BoundedVec::try_new(uniforms).unwrap(),
                    places: BoundedVec::try_new(process.places.clone()).unwrap(),
                    blocks: BoundedVec::try_new(process.blocks.clone()).unwrap(),
                    varyings: BoundedVec::try_new(varyings.collect()).unwrap(),
                    varyings_mode: process.varyings_mode,
                })
            }
            Question::Done(all) => {
                let done = all.iter().map(|which| {
                    let mut done = process.done.iter();
                    done.find(|(one, _)| one == which).map(|(_, came)| *came)
                });
                Answer::Done(BoundedVec::try_new(done.collect()).unwrap())
            }
            Question::BufferBytes(BytesOf { offset, bytes, .. }) => {
                let start = usize::try_from(offset).unwrap();
                let bytes = start..start.saturating_add(bytes as usize);
                let bytes = process.buffer.get(bytes);
                Answer::BufferBytes(
                    bytes.map(|bytes| BoundedBigBuffer::try_new(bytes.to_vec()).unwrap()),
                )
            }
        })
    }

    fn loss(&self) -> Option<Loss> {
        self.process().loss
    }
}

const PICTURE: WebGlPictureId = WebGlPictureId {
    context: WebGlContextId(1),
    number: 9,
};

/// It can have all that there is beyond WebGL, and has nothing of that.
fn created() -> Created {
    Created {
        limits: Limits {
            aliased_point_size_range: [1.0, 100.5],
            max_texture_size: 2048,
            max_renderbuffer_size: 2048,
            max_viewport_dims: [2048; 2],
            max_vertex_attribs: 16,
            ..Limits::LEAST
        },
        extensions: all_of(WebGlVersion::One).into_iter().collect(),
        webgl_2: None,
        has_astc_hdr: false,
        has_coherent_planes: false,
        is_antialiased: false,
    }
}

/// Every extension that contexts of `version` can have.
fn all_of(version: WebGlVersion) -> Vec<Extension> {
    let all = Extension::ALL.iter().copied();
    all.filter(|extension| extension.is_of(version)).collect()
}

/// The same of WebGL 2's.
fn created_2() -> Created {
    Created {
        extensions: all_of(WebGlVersion::Two).into_iter().collect(),
        webgl_2: Some(WebGl2Limits {
            max_element_index: 1 << 32,
            max_texture_lod_bias: 15.5,
            ..WebGl2Limits::LEAST
        }),
        ..created()
    }
}

const ATTRIBUTES: Attributes = Attributes {
    alpha: true,
    depth: false,
    stencil: false,
    antialias: false,
    premultiplied_alpha: true,
    preserve_drawing_buffer: false,
    power_preference: PowerPreference::Default,
    fail_if_major_performance_caveat: false,
    desynchronized: false,
};

const CANVAS: Size = Size::new(300, 150);

// Of its limits.
const ALIASED_POINT_SIZE_RANGE: u32 = 0x846D;
const MAX_TEXTURE_SIZE: u32 = 0x0D33;
const MAX_VIEWPORT_DIMS: u32 = 0x0D3A;

fn context() -> (Context, Fake) {
    let gpu = Fake::default();
    let near = Box::new(gpu.clone());
    let context = Context::new(near, WebGlVersion::One, created(), ATTRIBUTES, CANVAS);
    (context, gpu)
}

/// One of WebGL 2's.
fn context_2() -> (Context, Fake) {
    let gpu = Fake::default();
    let near = Box::new(gpu.clone());
    let context = Context::new(near, WebGlVersion::Two, created_2(), ATTRIBUTES, CANVAS);
    (context, gpu)
}

/// What the GPU process is told by `f`, sent as a task ends.
fn told<T>(
    context: &mut Context,
    gpu: &Fake,
    f: impl FnOnce(&mut Context) -> T,
) -> (Vec<String>, T) {
    let result = f(context);
    context.send();
    (gpu.told(), result)
}

/// Nothing is wrong.
const NONE: [u32; 0] = [];

/// The errors that `getError` has without asking.
fn errors(context: &mut Context) -> Vec<u32> {
    std::mem::take(&mut context.errors)
}

#[test]
fn commands_go_many_at_a_time_and_before_a_question() {
    let (mut context, gpu) = context();
    context.run(&Command::Flush);
    context.run(&Command::Clear { mask: 1 });
    assert!(gpu.process().told.is_empty(), "the task goes on");
    assert_eq!(context.take_error(), gl::NO_ERROR);
    assert_eq!(gpu.process().told, [["Flush", "Clear { mask: 1 }"]]);
    context.send();
    assert_eq!(gpu.process().told.len(), 1, "there is nothing more");

    // As many as are worth sending go while it draws on.
    gpu.told();
    for _ in 0..SEND_AT + 1 {
        context.run(&Command::Flush);
    }
    let told = gpu.told();
    assert_eq!(told.len(), SEND_AT);
    context.send();
    assert_eq!(gpu.told().len(), 1);
}

#[test]
fn a_frame_shows_all_that_was_called_before() {
    let (mut context, gpu) = context();
    context.run(&Command::Flush);
    assert_eq!(context.show(), Some(PICTURE));
    assert_eq!(gpu.told(), ["Flush"]);
    assert_eq!(gpu.process().asked, ["show"]);
    gpu.process().loss = Some(Loss::Gpu);
    // It hears so as it asks, and doesn't ask again.
    for _ in 0..2 {
        assert_eq!(context.show(), None);
        assert!(context.is_lost());
        assert_eq!(gpu.process().asked, ["show"; 2]);
    }
}

/// Another thread has the canvas: it hears of what is new there, and has what was there before.
#[test]
fn a_canvas_of_another_thread_has_all_that_was_called_before() {
    let (mut context, gpu) = context();
    context.run(&Command::Flush);
    let presented = |context: &mut Context, is_new| {
        let presented = context.present(is_new);
        presented.map(|presented| presented.context())
    };
    assert_eq!(presented(&mut context, true), Some(PICTURE.context));
    assert_eq!(gpu.told(), ["Flush"]);
    assert_eq!(gpu.process().asked, ["present"]);
    context.run(&Command::Flush);
    assert_eq!(presented(&mut context, false), Some(PICTURE.context));
    assert!(gpu.told().is_empty(), "the task goes on");
    assert!(!context.is_behind());
    gpu.process().is_behind = true;
    assert!(context.is_behind());
    context.send();
    gpu.process().loss = Some(Loss::Gpu);
    for is_new in [true, true, false] {
        assert_eq!(presented(&mut context, is_new), None);
        assert!(!context.is_behind());
        assert_eq!(gpu.process().asked, ["present"; 2]);
    }
}

/// What it draws on is as large as its canvas, where there is that.
#[test]
fn it_is_as_large_as_its_canvas() {
    let (mut context, gpu) = context();
    assert_eq!(context.size(), CANVAS);
    let resized = |context: &mut Context, width, height| {
        let is_new = context.resize(Size::new(width, height));
        context.send();
        (is_new, gpu.told(), context.size())
    };
    let is_now = |width, height| {
        let told = format!("Resize {{ width: {width}, height: {height} }}");
        (true, vec![told], Size::new(width, height))
    };
    assert_eq!(resized(&mut context, 300, 151), is_now(300, 151));
    assert_eq!(resized(&mut context, 0, 151), is_now(1, 151));
    let same = (false, vec![], Size::new(1, 151));
    assert_eq!(resized(&mut context, 1, 151), same);
    assert_eq!(resized(&mut context, 5000, 7), is_now(2048, 7));
    let near = Box::new(gpu.clone());
    let size = Size::new(0, 5000);
    let other = Context::new(near, WebGlVersion::Two, created_2(), ATTRIBUTES, size);
    assert_eq!(other.size(), Size::new(1, 2048));
    gpu.process().loss = Some(Loss::Gpu);
    assert!(context.is_lost_now());
    assert_eq!(context.size(), Size::default());
}

/// Direct3D has none, and would have the context lost.
#[test]
fn a_buffer_has_no_more_than_32_bits_hold() {
    let (mut context, gpu) = context();
    let mut told = |size| {
        let is_asked = context.buffer_data_of_size(gl::ARRAY_BUFFER, size, 7);
        context.send();
        (is_asked, gpu.told().len())
    };
    let most = i64::from(i32::MAX);
    // That there are fewer than none is for the driver to say.
    for size in [-1, 0, most] {
        assert_eq!(told(size), (true, 1), "{size}");
    }
    for size in [most + 1, i64::MAX] {
        assert_eq!(told(size), (false, 0), "{size}");
    }
    assert_eq!(errors(&mut context), [gl::INVALID_OPERATION]);
}

#[test]
fn a_lot_of_data_goes_in_pieces() {
    let (mut context, gpu) = context();
    let data = vec![0; MAX_DATA_BYTES + 1];
    let target = gl::ARRAY_BUFFER;
    let mut told = |f: &dyn Fn(&mut Context)| {
        f(&mut context);
        context.send();
        gpu.told()
    };
    let max = MAX_DATA_BYTES;
    let as_much = &data[1..];
    let all = told(&|context| context.buffer_data(target, as_much, 7));
    assert_eq!(all, [format!("BufferDataFrom {max}")]);
    let pieces = [
        format!(
            "BufferData {{ target: {target}, size: {}, usage: 7 }}",
            max + 1
        ),
        format!("BufferSubData 0 {max}"),
        format!("BufferSubData {max} 1"),
    ];
    assert_eq!(
        told(&|context| context.buffer_data(target, &data, 7)),
        pieces
    );
    let pieces = [
        format!("BufferSubData 5 {max}"),
        format!("BufferSubData {} 1", max + 5),
    ];
    assert_eq!(
        told(&|context| context.buffer_sub_data(target, 5, &data)),
        pieces
    );
    // Nothing is copied, but there may be something wrong with it.
    assert_eq!(
        told(&|context| context.buffer_sub_data(target, 9, &[])),
        ["BufferSubData 9 0"]
    );
    let past = told(&|context| context.buffer_sub_data(target, i64::MAX, &data));
    assert_eq!(past, [format!("BufferSubData {} {max}", i64::MAX)]);
    assert_eq!(errors(&mut context), [gl::INVALID_VALUE]);
}

/// The page's own errors come first, each once; then those of the GPU process.
#[test]
fn errors_are_of_both() {
    let (mut context, gpu) = context();
    gpu.process().errors = vec![gl::OUT_OF_MEMORY];
    for error in [gl::INVALID_VALUE, gl::INVALID_ENUM, gl::INVALID_VALUE] {
        context.fail(error);
    }
    assert_eq!(context.take_error(), gl::INVALID_VALUE);
    assert_eq!(context.take_error(), gl::INVALID_ENUM);
    assert!(gpu.process().asked.is_empty());
    assert_eq!(context.take_error(), gl::OUT_OF_MEMORY);
    assert_eq!(context.take_error(), gl::NO_ERROR);
}

#[test]
fn a_lost_context_does_nothing() {
    let (mut context, gpu) = context();
    let buffer = context.create_buffer();
    let shader = context.create_shader(gl::VERTEX_SHADER).unwrap();
    let program = context.create_program();
    context.fail(gl::INVALID_VALUE);
    gpu.process().loss = Some(Loss::Gpu);
    assert!(!context.is_lost() && context.attributes() == Some(ATTRIBUTES));
    assert!(context.is_lost_now() && context.is_lost());
    assert_eq!(context.attributes(), None);
    // It hears so once, and nothing of what was wrong before.
    context.fail(gl::INVALID_VALUE);
    assert_eq!(context.take_error(), gl::CONTEXT_LOST_WEBGL);
    assert_eq!(context.take_error(), gl::NO_ERROR);
    assert!(context.is_lost_now());
    assert_eq!(context.take_error(), gl::NO_ERROR);

    // There are new ones of each, which are of no more use than the others.
    let buffers = [buffer, context.create_buffer()];
    let shaders = [shader, context.create_shader(gl::VERTEX_SHADER).unwrap()];
    assert!(context.create_shader(1).is_none());
    let programs = [program, context.create_program()];
    for buffer in &buffers {
        assert!(!context.bind_buffer(gl::ARRAY_BUFFER, Some(buffer)));
        assert!(!context.is_buffer(buffer));
        assert!(!context.delete_buffer(buffer) && !buffer.is_deleted());
    }
    assert!(!shaders.iter().any(|shader| context.is_shader(shader)));
    assert!(!programs.iter().any(|program| context.is_program(program)));
    let ([shader, ..], [program, _]) = (shaders, programs);
    assert!(!context.bind_buffer(gl::ARRAY_BUFFER, None));
    assert!(!context.use_program(None, None));
    assert_eq!(context.source_of_shader(&shader), None);
    assert_eq!(context.compiled(&shader, |_| ()), None);
    assert_eq!(context.linked(&program, |_| ()), None);
    assert_eq!(context.active_uniform(&program, 0), None);
    assert_eq!(context.uniform_location(&program, "a"), None);
    assert_eq!(context.attribute_location(&program, "at"), -1);
    assert_eq!(context.attribute_offset(0, 1), 0);
    let precision = context.shader_precision(gl::VERTEX_SHADER, gl::LOW_INT);
    assert_eq!(precision, None);
    for parameter in [
        context.buffer_parameter(gl::ARRAY_BUFFER, gl::BUFFER_SIZE),
        context.attribute_parameter(0, gl::VERTEX_ATTRIB_ARRAY_SIZE),
    ] {
        assert_eq!(parameter, Parameter::None);
    }
    context.bind_attribute_location(&program, 0, "a");
    context.validate_program(&program);
    for name in [gl::VERSION, MAX_TEXTURE_SIZE, gl::BLEND, 1] {
        assert_eq!(context.parameter(name), Parameter::None);
    }
    assert!(!context.is_enabled(gl::BLEND) && !context.is_enabled(1));
    assert_eq!(context.take_error(), gl::NO_ERROR);
    context.run(&Command::Flush);
    context.send();
    let process = gpu.process();
    assert!(process.told.is_empty() && process.asked.is_empty());
}

/// What a page asked for, it has where the GPU has it.
#[test]
fn it_has_smooth_edges_if_they_were_asked_for_and_there_are_any() {
    let asked = Attributes {
        antialias: true,
        depth: true,
        ..ATTRIBUTES
    };
    let buffer = asked.drawing_buffer();
    assert!(buffer.antialias && buffer.depth && buffer.alpha);
    assert!(!buffer.stencil && !buffer.is_preserved);
    for is_antialiased in [false, true] {
        let created = Created {
            is_antialiased,
            ..created()
        };
        let gpu = Box::new(Fake::default());
        let context = Context::new(gpu, WebGlVersion::One, created, asked, CANVAS);
        let has = Attributes {
            antialias: is_antialiased,
            ..asked
        };
        assert_eq!(context.attributes(), Some(has));
    }
}

/// Each by the type that WebGL has for it; those that never change without asking.
#[test]
fn a_context_tells_its_numbers() {
    let (mut context, gpu) = context();
    let text = |text: &'static str| Parameter::Text(text.into());
    for (name, wanted) in [
        (gl::VERSION, text("WebGL 1.0 (OpenGL ES 2.0 Chromium)")),
        (gl::VENDOR, text("WebKit")),
        (MAX_TEXTURE_SIZE, Parameter::Number(2048)),
        (MAX_VIEWPORT_DIMS, Parameter::Numbers(vec![2048; 2])),
        (
            ALIASED_POINT_SIZE_RANGE,
            Parameter::Floats(vec![1.0, 100.5]),
        ),
        (gl::COMPRESSED_TEXTURE_FORMATS, Parameter::Enums(vec![])),
    ] {
        assert_eq!(context.parameter(name), wanted, "{name:#x}");
    }
    assert!(gpu.process().asked.is_empty());

    context.run(&Command::Flush);
    gpu.process().integers = vec![-1, 0, 3, 4];
    gpu.process().floats = vec![0.5, 1.0];
    for (name, wanted) in [
        (gl::VIEWPORT, Parameter::Numbers(vec![-1, 0, 3, 4])),
        (
            gl::COLOR_WRITEMASK,
            Parameter::Bools(vec![true, false, true, true]),
        ),
        (gl::DEPTH_WRITEMASK, Parameter::Bool(true)),
        (gl::STENCIL_REF, Parameter::Number(-1)),
        (gl::STENCIL_WRITEMASK, Parameter::Enum(u32::MAX)),
        (gl::DEPTH_RANGE, Parameter::Floats(vec![0.5, 1.0])),
        (gl::LINE_WIDTH, Parameter::Float(0.5)),
    ] {
        gpu.process().asked.clear();
        assert_eq!(context.parameter(name), wanted, "{name:#x}");
        let of = if matches!(name, gl::DEPTH_RANGE | gl::LINE_WIDTH) {
            "Floats"
        } else {
            "Integers"
        };
        let asked = format!("{of}({:?})", Numbers::OfContext { name });
        assert_eq!(gpu.process().asked, [asked]);
    }
    assert_eq!(gpu.told(), ["Flush"], "it goes before what is asked");
    // ANGLE has more than WebGL.
    gpu.process().asked.clear();
    for name in [0x8D57, 0x92E0, 0] {
        assert_eq!(context.parameter(name), Parameter::None);
        assert_eq!(errors(&mut context), [gl::INVALID_ENUM]);
    }
    assert!(gpu.process().asked.is_empty());
    // The GPU process hasn't one that it should.
    gpu.process().integers.clear();
    assert_eq!(context.parameter(gl::STENCIL_REF), Parameter::None);
    assert!(!context.is_lost());
}

#[test]
fn only_what_webgl_can_do_is_turned_on() {
    let (mut context, gpu) = context();
    assert!(context.is_enabled(gl::BLEND) && !context.is_enabled(gl::DITHER));
    for capability in [gl::BLEND, gl::STENCIL_TEST, 0x92E0] {
        context.plain(Plain::Enable { capability });
        context.plain(Plain::Disable { capability });
    }
    assert!(!context.is_enabled(0x92E0));
    assert_eq!(errors(&mut context), [gl::INVALID_ENUM]);
    context.plain(Plain::CullFace { mode: 0x92E0 });
    context.send();
    let told = [
        "Plain(Enable { capability: 3042 })",
        "Plain(Disable { capability: 3042 })",
        "Plain(Enable { capability: 2960 })",
        "Plain(Disable { capability: 2960 })",
        "Plain(CullFace { mode: 37600 })",
    ];
    assert_eq!(gpu.told(), told);
}

/// What a task had drawn that nothing shows: the GPU begins with it at the task's end, whenever
/// it was sent, and once.
#[test]
fn the_gpu_begins_at_the_end_of_a_task_that_shows_nothing() {
    let (mut context, gpu) = context();
    let mut submits = |task: &mut dyn FnMut(&mut Context)| {
        let before = gpu.process().submitted;
        task(&mut context);
        assert_eq!(gpu.process().submitted, before);
        context.end_task();
        gpu.process().submitted - before
    };
    let draw = |context: &mut Context| context.run(&Command::Flush);
    assert_eq!(submits(&mut |_| {}), 0);
    assert_eq!(submits(&mut |context| draw(context)), 1);
    assert_eq!(submits(&mut |_| {}), 0, "there is no more");
    let sends = &mut |context: &mut Context| {
        draw(context);
        context.send();
    };
    assert_eq!(submits(sends), 1);
    assert_eq!(
        submits(&mut |context| assert_eq!(context.take_error(), 0)),
        0
    );
    let shows: [fn(&mut Context); 2] = [
        |context| assert!(context.show().is_some()),
        |context| assert!(context.present(true).is_some()),
    ];
    for shows in shows {
        let shows_all = &mut |context: &mut Context| {
            draw(context);
            shows(context);
        };
        assert_eq!(submits(shows_all), 0);
        let goes_on = &mut |context: &mut Context| {
            shows(context);
            draw(context);
        };
        assert_eq!(submits(goes_on), 1);
    }
    let shows_what_was = &mut |context: &mut Context| {
        draw(context);
        context.present(false);
    };
    assert_eq!(submits(shows_what_was), 1);
    gpu.process().loss = Some(Loss::Gpu);
    assert_eq!(submits(&mut |context| draw(context)), 0);
}

/// A page may draw other canvases with its own as often as it likes: they have the same
/// image till it has something else done. The GPU is to begin with what it is of.
#[test]
fn a_canvas_is_one_image_till_something_is_asked_of_it() {
    let (mut context, gpu) = context();
    let draw = |context: &mut Context| context.run(&Command::Flush);
    let snapshot = |context: &mut Context| context.snapshot().map(|image| image.id);
    let asked = || std::mem::take(&mut gpu.process().asked);
    draw(&mut context);
    assert_eq!(snapshot(&mut context), None);
    // It may have room later.
    assert!(!context.is_lost());
    assert_eq!(asked().len(), 1);
    let is_lost = Arc::new(AtomicBool::new(false));
    gpu.process().snapshots = Some(Arc::clone(&is_lost));
    gpu.told();
    draw(&mut context);
    let first = snapshot(&mut context);
    assert!(first.is_some());
    assert!(!gpu.told().is_empty(), "it was drawn before");
    assert_eq!(snapshot(&mut context), first);
    assert_eq!(asked(), [format!("snapshot {CANVAS:?}")]);
    context.end_task();
    assert_eq!(gpu.process().submitted, 0);
    assert_eq!(snapshot(&mut context), first);

    let mut last = first;
    let changes: [fn(&mut Context); 5] = [
        |context| context.run(&Command::Flush),
        |context| assert!(context.show().is_some()),
        |context| assert!(context.present(true).is_some()),
        |context| context.empty_canvas(),
        |context| assert!(context.resize(Size::new(7, 5))),
    ];
    for change in changes {
        change(&mut context);
        let next = snapshot(&mut context);
        assert!(next.is_some() && next != last);
        assert_eq!(snapshot(&mut context), next);
        last = next;
    }
    assert_eq!(
        asked().last().unwrap(),
        &format!("snapshot {:?}", context.size())
    );
    // What another thread draws on stays as it was presented.
    assert!(context.present(false).is_some());
    assert_eq!(snapshot(&mut context), last);

    is_lost.store(true, Ordering::Relaxed);
    let next = snapshot(&mut context);
    assert!(next.is_some() && next != last);
    is_lost.store(false, Ordering::Relaxed);
    let image = context.snapshot().unwrap().downgrade();
    assert!(!image.is_gone());
    context.lose_by_page();
    assert!(image.is_gone() && snapshot(&mut context).is_none());
}

/// An answer to another question is of no more use than none.
#[test]
fn an_answer_to_something_else_is_the_contexts_end() {
    struct Confused;
    impl Gpu for Confused {
        fn run(&self, _: BoundedBigBuffer<MAX_BATCH_BYTES>) {}
        fn show(&self) -> Option<WebGlPictureId> {
            None
        }
        fn present(&self) -> Option<()> {
            None
        }
        fn snapshot(&self, _: Size) -> Option<ImageData> {
            None
        }
        fn submit(&self) {}
        fn video(&self, _: &ImageData, _: VideoConversion) -> bool {
            false
        }
        fn canvas(&self, _: &ImageData, _: CanvasConversion) -> bool {
            false
        }
        fn presented(&self) -> Arc<dyn Presented> {
            unreachable!("nothing is")
        }
        fn is_behind(&self) -> bool {
            false
        }
        fn ask(&self, _: Question) -> Option<Answer> {
            Some(Answer::Created(Box::new(created())))
        }
        fn loss(&self) -> Option<Loss> {
            None
        }
    }
    let ask: [fn(&mut Context); 7] = [
        |context| assert_eq!(context.attribute_offset(0, 1), 0),
        |context| assert_eq!(context.take_error(), gl::CONTEXT_LOST_WEBGL),
        |context| assert_eq!(context.parameter(gl::VIEWPORT), Parameter::None),
        |context| assert_eq!(context.parameter(gl::LINE_WIDTH), Parameter::None),
        |context| assert!(!context.is_enabled(gl::BLEND)),
        |context| {
            let shader = context.create_shader(gl::VERTEX_SHADER).unwrap();
            assert_eq!(context.compiled(&shader, |_| ()), None);
        },
        |context| {
            let program = context.create_program();
            assert_eq!(context.linked(&program, |_| ()), None);
        },
    ];
    for ask in ask {
        let gpu = Box::new(Confused);
        let mut context = Context::new(gpu, WebGlVersion::One, created(), ATTRIBUTES, CANVAS);
        ask(&mut context);
        assert!(context.is_lost());
    }
}

/// It is found out by whatever is asked, or sent.
#[test]
fn a_context_is_lost_as_it_is_asked_or_sent_something() {
    let ask: [fn(&mut Context, &Shader, &Program); 4] = [
        |context, _, _| assert_eq!(context.take_error(), gl::CONTEXT_LOST_WEBGL),
        |context, shader, _| assert_eq!(context.compiled(shader, |_| ()), None),
        |context, _, program| assert_eq!(context.linked(program, |_| ()), None),
        |context, _, _| context.send(),
    ];
    for (ask, has_more) in ask.into_iter().zip([false, false, false, true]) {
        let (mut context, gpu) = context();
        let shader = context.create_shader(gl::VERTEX_SHADER).unwrap();
        let program = context.create_program();
        context.send();
        gpu.told();
        if has_more {
            context.run(&Command::Flush);
        }
        gpu.process().loss = Some(Loss::Gpu);
        ask(&mut context, &shader, &program);
        assert!(context.is_lost());
        assert!(gpu.told().is_empty());
    }
}

#[test]
fn a_buffer_is_there_till_it_is_deleted_or_let_go() {
    let (mut context, gpu) = context();
    let [one, other] = [(); 2].map(|()| context.create_buffer());
    let created = |number| format!("CreateBuffer {{ buffer: BufferId({number}) }}");
    context.send();
    assert_eq!(gpu.told(), [created(1), created(2)]);
    assert!(!context.is_buffer(&one), "nothing was bound");
    let bind = |context: &mut Context, target, buffer: &Buffer| {
        let is_bound = context.bind_buffer(target, Some(buffer));
        (is_bound, errors(context))
    };
    assert_eq!(bind(&mut context, gl::ARRAY_BUFFER, &one), (true, vec![]));
    assert!(context.is_buffer(&one));
    // It is for one of the two alone.
    let wrong = |error| (false, vec![error]);
    let indices = bind(&mut context, gl::ELEMENT_ARRAY_BUFFER, &one);
    assert_eq!(indices, wrong(gl::INVALID_OPERATION));
    assert_eq!(bind(&mut context, 1, &one), wrong(gl::INVALID_ENUM));
    assert_eq!(
        bind(&mut context, gl::ELEMENT_ARRAY_BUFFER, &other),
        (true, vec![])
    );
    assert!(context.bind_buffer(gl::ARRAY_BUFFER, None));
    let bound = |target, buffer| format!("{:?}", Command::BindBuffer { target, buffer });
    context.send();
    let all = [
        bound(gl::ARRAY_BUFFER, Some(BufferId(1))),
        bound(gl::ELEMENT_ARRAY_BUFFER, Some(BufferId(2))),
        bound(gl::ARRAY_BUFFER, None),
    ];
    assert_eq!(gpu.told(), all);

    let deleted = |number| format!("DeleteBuffer {{ buffer: BufferId({number}) }}");
    assert!(context.delete_buffer(&one) && !context.delete_buffer(&one));
    assert!(one.is_deleted() && !context.is_buffer(&one));
    assert_eq!(
        bind(&mut context, gl::ARRAY_BUFFER, &one),
        wrong(gl::INVALID_OPERATION)
    );
    drop(one);
    context.send();
    assert_eq!(gpu.told(), [deleted(1)]);
    // A GC found out that the page can't reach it.
    std::thread::spawn(move || drop(other)).join().unwrap();
    context.send();
    assert_eq!(gpu.told(), [deleted(2)]);
}

#[test]
fn an_object_is_of_one_context() {
    let ((mut context, gpu), (mut another, _)) = (context(), self::context());
    let buffer = another.create_buffer();
    let shader = another.create_shader(gl::VERTEX_SHADER).unwrap();
    let program = another.create_program();
    assert!(another.bind_buffer(gl::ARRAY_BUFFER, Some(&buffer)));
    let wrong: [&dyn Fn(&mut Context) -> bool; 9] = [
        &|context| context.bind_buffer(gl::ARRAY_BUFFER, Some(&buffer)),
        &|context| context.delete_buffer(&buffer),
        &|context| context.may_use_shader(&shader),
        &|context| context.may_use_program(&program),
        &|context| context.use_program(Some(&program), None),
        &|context| context.compiled(&shader, |_| ()).is_some(),
        &|context| {
            context.bind_attribute_location(&program, 0, "at");
            context.validate_program(&program);
            context.uniform_location(&program, "a").is_some()
                || context.active_attribute(&program, 0).is_some()
        },
        &|context| {
            context.delete_program(&program);
            context.delete_shader(&shader);
            program.is_deleted() || shader.is_deleted()
        },
        &|context| {
            context.compile_shader(&shader);
            context.shader_source(&shader, "");
            context.link_program(&program);
            context.source_of_shader(&shader).is_some()
        },
    ];
    for (which, wrong) in wrong.iter().enumerate() {
        assert!(!wrong(&mut context), "{which}");
        assert_eq!(errors(&mut context), [gl::INVALID_OPERATION], "{which}");
    }
    assert!(!context.is_buffer(&buffer));
    assert!(!context.is_shader(&shader) && !context.is_program(&program));
    context.send();
    assert!(gpu.told().is_empty());
    assert!(another.is_buffer(&buffer) && another.is_shader(&shader));
}

#[test]
fn a_shader_is_compiled_once_and_how_is_asked_once() {
    let (mut context, gpu) = context();
    assert!(context.create_shader(5).is_none());
    assert_eq!(errors(&mut context), [gl::INVALID_ENUM]);
    let shader = context.create_shader(gl::FRAGMENT_SHADER).unwrap();
    assert_eq!(shader.kind(), gl::FRAGMENT_SHADER);
    assert_eq!(context.source_of_shader(&shader).as_deref(), Some(""));
    let source = "// \u{e9}\u{1F600}";
    context.shader_source(&shader, source);
    assert_eq!(context.source_of_shader(&shader).as_deref(), Some(source));
    context.compile_shader(&shader);
    assert!(gpu.process().asked.is_empty());
    let is_ok = |context: &mut Context| context.compiled(&shader, |compiled| compiled.is_ok);
    assert_eq!([(); 2].map(|()| is_ok(&mut context)), [Some(true); 2]);
    assert_eq!(gpu.process().asked, ["Compiled(ShaderId(1))"]);
    let told = gpu.told();
    assert_eq!(
        told[1],
        "ShaderSource { shader: ShaderId(1), source: \"// ???\" }"
    );
    assert_eq!(told[2..], ["CompileShader { shader: ShaderId(1) }"]);
    // What was called before it goes first, if one message doesn't hold both.
    for _ in 0..64 {
        context.run(&Command::Flush);
    }
    context.shader_source(&shader, &" ".repeat(MAX_BATCH_BYTES - 64));
    context.send();
    let told = gpu.told();
    assert_eq!(told.len(), 65);
    assert!(told[..64].iter().all(|command| command == "Flush"));
    assert!(told[64].starts_with("ShaderSource"));
    assert!(errors(&mut context).is_empty());
    // One that no message holds.
    gpu.told();
    context.shader_source(&shader, &" ".repeat(MAX_BATCH_BYTES));
    context.send();
    assert_eq!(errors(&mut context), [gl::OUT_OF_MEMORY]);
    assert!(gpu.told().is_empty());
    gpu.process().fails_to_compile = true;
    context.compile_shader(&shader);
    assert_eq!(is_ok(&mut context), Some(false));
    let log = context.compiled(&shader, |compiled| compiled.log.as_str().to_owned());
    assert_eq!(log.as_deref(), Some("said"));
    assert_eq!(gpu.process().asked.len(), 2);
}

/// Deleted, a shader is there while a program has it, and a program while the context
/// draws with it.
/// The GPU process is told of what the canvas's stand for, when that is another; what those
/// of an image are to be, whoever makes it is.
#[test]
fn colors_are_of_a_color_space() {
    use PredefinedColorSpace::{DisplayP3, Srgb};
    let (mut context, gpu) = context();
    let of_both = |context: &Context| {
        (
            context.drawing_buffer_color_space(),
            context.unpack_color_space(),
        )
    };
    assert_eq!(of_both(&context), (Srgb, Srgb));
    assert!(!context.set_drawing_buffer_color_space(Srgb));
    assert!(context.set_drawing_buffer_color_space(DisplayP3));
    assert!(!context.set_drawing_buffer_color_space(DisplayP3));
    assert_eq!(of_both(&context), (DisplayP3, Srgb));
    assert!(context.set_drawing_buffer_color_space(Srgb));
    context.set_unpack_color_space(DisplayP3);
    assert_eq!(of_both(&context), (Srgb, DisplayP3));
    context.send();
    let told = [
        "DrawingBufferColorSpace(DisplayP3)",
        "DrawingBufferColorSpace(Srgb)",
    ];
    assert_eq!(gpu.told(), told);
}

#[test]
fn what_is_in_use_is_deleted_after() {
    let (mut context, gpu) = context();
    let shader = context.create_shader(gl::VERTEX_SHADER).unwrap();
    let [one, other] = [(); 2].map(|()| context.create_program());
    context.attach_shader(&one, &shader);
    context.attach_shader(&other, &shader);
    context.link_program(&one);
    assert!(context.use_program(Some(&one), None));
    let gone = |context: &mut Context, f: &dyn Fn(&mut Context)| {
        context.send();
        gpu.told();
        told(context, &gpu, f).0
    };
    assert!(gone(&mut context, &|context| context.delete_shader(&shader)).is_empty());
    assert!(gone(&mut context, &|context| context.delete_program(&one)).is_empty());
    assert!(shader.is_deleted() && one.is_deleted() && !one.is_gone());
    assert!(context.is_shader(&shader) && context.is_program(&one));
    assert!(context.may_use_shader(&shader) && context.may_use_program(&one));

    // Drawing with it again is no end of it.
    let use_again = gone(&mut context, &|context| {
        assert!(context.use_program(Some(&one), Some(&one)));
    });
    assert!(use_again.is_empty());
    let ended = gone(&mut context, &|context| {
        assert!(context.use_program(None, Some(&one)))
    });
    let deleted = "DeleteProgram { program: ProgramId(2) }";
    assert_eq!(ended, ["UseProgram { program: None }", deleted]);
    assert!(one.is_gone() && !context.is_program(&one));
    assert!(!context.may_use_program(&one));
    assert_eq!(errors(&mut context), [gl::INVALID_VALUE]);
    assert!(gone(&mut context, &|context| context.release_shader(&shader)).is_empty());
    let ended = gone(&mut context, &|context| {
        context.delete_program(&other);
        context.release_shader(&shader);
    });
    let deleted = [
        "DeleteProgram { program: ProgramId(3) }",
        "DeleteShader { shader: ShaderId(1) }",
    ];
    assert_eq!(ended, deleted);
    assert!(!context.is_shader(&shader));
    drop((shader, one, other));
    assert!(gone(&mut context, &|_| {}).is_empty());

    // One that isn't deleted stays when it is in use no more.
    let shader = context.create_shader(gl::VERTEX_SHADER).unwrap();
    let program = context.create_program();
    context.attach_shader(&program, &shader);
    let ended = gone(&mut context, &|context| {
        context.delete_program(&program);
        context.release_shader(&shader);
    });
    assert_eq!(ended, ["DeleteProgram { program: ProgramId(5) }"]);
    assert!(context.is_shader(&shader));
}

#[test]
fn shaders_and_programs_tell_their_numbers() {
    let (mut context, gpu) = context();
    let shader = context.create_shader(gl::VERTEX_SHADER).unwrap();
    let program = context.create_program();
    context.attach_shader(&program, &shader);
    context.link_program(&program);
    assert!(context.use_program(Some(&program), None));
    let of_shader = |context: &mut Context, name| context.shader_parameter(&shader, name);
    let of_program = |context: &mut Context, name| context.program_parameter(&program, name, 1);
    let is = |is| Parameter::Bool(is);
    for is_ok in [true, false] {
        gpu.process().fails_to_compile = !is_ok;
        context.compile_shader(&shader);
        assert_eq!(of_shader(&mut context, gl::COMPILE_STATUS), is(is_ok));
        context.link_program(&program);
        assert_eq!(of_program(&mut context, gl::LINK_STATUS), is(is_ok));
    }
    for is_deleted in [false, true] {
        if is_deleted {
            context.delete_shader(&shader);
            context.delete_program(&program);
        }
        assert_eq!(of_shader(&mut context, gl::DELETE_STATUS), is(is_deleted));
        assert_eq!(of_program(&mut context, gl::DELETE_STATUS), is(is_deleted));
    }
    let kind = Parameter::Enum(gl::VERTEX_SHADER);
    assert_eq!(of_shader(&mut context, gl::SHADER_TYPE), kind);
    let one = Parameter::Number(1);
    assert_eq!(of_program(&mut context, gl::ATTACHED_SHADERS), one);
    assert_eq!(of_program(&mut context, gl::ACTIVE_ATTRIBUTES), one);
    let none = Parameter::Number(0);
    assert_eq!(of_program(&mut context, gl::ACTIVE_UNIFORMS), none);
    assert!(errors(&mut context).is_empty());
    assert_eq!(of_shader(&mut context, gl::LINK_STATUS), Parameter::None);
    assert_eq!(errors(&mut context), [gl::INVALID_ENUM]);
    assert_eq!(
        of_program(&mut context, gl::COMPILE_STATUS),
        Parameter::None
    );
    assert_eq!(errors(&mut context), [gl::INVALID_ENUM]);
    assert!(context.use_program(None, Some(&program)));
    assert_eq!(of_program(&mut context, gl::DELETE_STATUS), Parameter::None);
    assert_eq!(errors(&mut context), [gl::INVALID_VALUE]);
}
