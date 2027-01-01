//! WebGL from script, with a GPU process that is the test: `getContext`, what the members
//! take their arguments for, the commands that they send, what they answer, and that what
//! is bound is kept though a page let go of it. (`webgl`'s own tests have its errors and
//! its batches; `shell`'s one that ANGLE draws with.)

mod awaited;
mod buffers;
mod extensions;
mod feedback;
mod framebuffers;
mod local_storage;
mod loss;
mod offscreen;
mod programs;
mod sources;
mod textures;
mod volumes;
mod webgl2;

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use canvas::bitmap::{
    ImageBitmapData, ImageBitmapOptions, ImageBitmapSourceData, PremultiplyAlpha,
};
use dom_api::{ClassicScript, EngineSettings, ScriptEngine};
use gfx::PredefinedColorSpace;
use protocol::webgl::{
    ActiveInfo, Awaited, Blocks, BytesOf, CanvasConversion, Data, Extension, Log, MAX_BATCH_BYTES,
    Numbers, Pixels, PixelsOf, Texels, Text, UniformBlock, UniformPlace, VideoConversion,
    WebGlContextId, commands,
};
use protocol::{BoundedBigBuffer, BoundedString, BoundedVec};
use webgl::{
    Answer, Command, Compiled, Created, DrawingBufferAttributes, Gpu, Limits, Linked, Loss,
    NoContext, Presented, PresentedRows, Question, UniformKind, Wanted, WebGl2Limits,
    WebGlPictureId, WebGlVersion,
};

/// What the GPU process was told, and what it answers.
#[derive(Debug, Default)]
struct Process {
    created: Vec<Wanted>,
    /// Why it makes none.
    refuses: Option<NoContext>,
    /// How many pictures it was to show.
    shown: u64,
    /// How many times the GPU was to begin with what nothing shows.
    submitted: u32,
    /// Whether there are too many that it has yet to draw.
    is_behind: bool,
    /// What each read of what it presented gives.
    presented: VecDeque<PresentedRows>,
    told: Vec<String>,
    /// The pixels of what went into textures, and the blocks.
    uploaded: Vec<Vec<u8>>,
    /// How many batches that came in.
    batches: usize,
    errors: Vec<u32>,
    fails_to_compile: bool,
    loss: Option<Loss>,
    /// What there is beyond WebGL that it can't turn on.
    without: Vec<Extension>,
    /// Whoever asks for pixels loses its context, and no other does.
    has_no_pixels: bool,
    /// What each pixel of a canvas is.
    colors: Option<[u8; 4]>,
    /// What the GPU is done with, and what came of that.
    done: Vec<(Awaited, u32)>,
    /// The number of the texture that any plane is of.
    of_plane: Option<i32>,
    /// Whether it has the pictures of videos that are on the GPU.
    has_videos: bool,
    /// And those that are canvases'.
    has_canvases: bool,
    /// Whether it has room for what is on canvases, for others to be drawn with.
    has_room: bool,
}

/// What is on a canvas, which nobody here reads.
struct Kept;

impl gfx::TextureBacking for Kept {
    fn read(&self) -> Option<Vec<u8>> {
        None
    }

    fn is_lost(&self) -> bool {
        false
    }
}

/// Those of `which` of something drawn that is 3 pixels wide and 2 high: their bytes are 1,
/// 2, 3 and so on.
fn pixels(which: PixelsOf) -> Pixels {
    let columns = which.width.min(3 - which.x);
    let rows = which.height.min(2 - which.y);
    let bytes: Vec<u8> = (1..=u8::try_from(which.bytes).unwrap()).collect();
    Pixels {
        columns: columns.try_into().unwrap(),
        rows: rows.try_into().unwrap(),
        bytes: BoundedBigBuffer::try_new(bytes).unwrap(),
    }
}

/// The numbers that a command has as bytes.
fn unsigned(Data(bytes): Data<'_>) -> Vec<u32> {
    let numbers = bytes.as_chunks().0.iter();
    numbers.map(|one| u32::from_ne_bytes(*one)).collect()
}

#[derive(Clone, Debug, Default)]
struct Fake(Arc<Mutex<Process>>);

impl Presented for Fake {
    fn context(&self) -> WebGlContextId {
        WebGlContextId(1)
    }

    fn read(&self, from: u32) -> Option<PresentedRows> {
        let mut process = self.0.lock().unwrap();
        process.told.push(format!("reads from {from}"));
        process.presented.pop_front()
    }
}

impl Gpu for Fake {
    fn run(&self, batch: BoundedBigBuffer<MAX_BATCH_BYTES>) {
        let of_batch = commands(&batch).map(|command| match command.unwrap() {
            Command::BufferDataFrom { data, .. } => format!("BufferDataFrom {:?}", data.0),
            Command::BufferSubData { offset, data, .. } => {
                format!("BufferSubData {offset} {:?}", data.0)
            }
            Command::Plain(plain) => format!("{plain:?}"),
            Command::DrawBuffers { buffers } => format!("DrawBuffers {:?}", unsigned(buffers)),
            Command::BeginPixelLocalStorage { loads } => format!("begins {:?}", unsigned(loads)),
            Command::EndPixelLocalStorage { stores } => format!("ends {:?}", unsigned(stores)),
            Command::MultiDraw {
                mode,
                kind,
                is_instanced,
                draws,
            } => {
                let draws = draws.as_chunks().0.iter();
                let draws: Vec<_> = draws.map(|one| i32::from_ne_bytes(*one)).collect();
                format!(
                    "MultiDraw {{ mode: {mode}, kind: {kind:?}, is_instanced: {is_instanced}, draws: {draws:?} }}"
                )
            }
            Command::Uniform {
                location,
                kind,
                is_transposed,
                values,
            } => {
                let number = |bytes: &[u8; 4]| match kind {
                    UniformKind::Int1
                    | UniformKind::Int2
                    | UniformKind::Int3
                    | UniformKind::Int4 => i32::from_ne_bytes(*bytes).to_string(),
                    UniformKind::Uint1
                    | UniformKind::Uint2
                    | UniformKind::Uint3
                    | UniformKind::Uint4 => u32::from_ne_bytes(*bytes).to_string(),
                    _ => f32::from_ne_bytes(*bytes).to_string(),
                };
                let numbers: Vec<_> = values.as_chunks().0.iter().map(number).collect();
                let by_row = if is_transposed { " by row" } else { "" };
                format!("{kind:?} at {location}{by_row}: {}", numbers.join(" "))
            }
            Command::TransformFeedbackVaryings {
                program,
                names,
                mode,
            } => {
                let names = str::from_utf8(&names).unwrap();
                format!("{program:?} writes {names:?} {mode}")
            }
            command => format!("{command:?}"),
        });
        let uploaded = commands(&batch).filter_map(|command| match command.unwrap() {
            Command::TexImage { pixels, .. } | Command::TexSubImage { pixels, .. } => {
                match pixels {
                    Texels::Here(pixels) => Some(pixels.0.to_vec()),
                    Texels::InBuffer { .. } | Texels::Zeros | Texels::Picture => None,
                }
            }
            Command::CompressedTexImage { blocks, .. }
            | Command::CompressedTexSubImage { blocks, .. } => match blocks {
                Blocks::Here(blocks) => Some(blocks.0.to_vec()),
                Blocks::InBuffer { .. } => None,
            },
            _ => None,
        });
        let mut process = self.0.lock().unwrap();
        process.told.extend(of_batch);
        process.uploaded.extend(uploaded);
        process.batches += 1;
    }

    fn show(&self) -> Option<WebGlPictureId> {
        let mut process = self.0.lock().unwrap();
        process.shown += 1;
        let number = process.shown;
        process.told.push(format!("picture {number}"));
        process.loss.is_none().then_some(WebGlPictureId {
            context: WebGlContextId(1),
            number,
        })
    }

    fn present(&self) -> Option<()> {
        let mut process = self.0.lock().unwrap();
        process.told.push("presents".into());
        process.loss.is_none().then_some(())
    }

    fn snapshot(&self, size: gfx::Size) -> Option<gfx::ImageData> {
        let mut process = self.0.lock().unwrap();
        if !process.has_room {
            return None;
        }
        process.told.push(format!("keeps {size:?}"));
        Some(gfx::ImageData::on_gpu(size, Kept))
    }

    fn submit(&self) {
        self.0.lock().unwrap().submitted += 1;
    }

    fn video(&self, _: &gfx::ImageData, conversion: VideoConversion) -> bool {
        let mut process = self.0.lock().unwrap();
        process.told.push(format!("{conversion:?}"));
        process.has_videos
    }

    fn canvas(&self, _: &gfx::ImageData, conversion: CanvasConversion) -> bool {
        let mut process = self.0.lock().unwrap();
        process.told.push(format!("{conversion:?}"));
        process.has_canvases
    }

    fn presented(&self) -> Arc<dyn Presented> {
        Arc::new(self.clone())
    }

    fn is_behind(&self) -> bool {
        self.0.lock().unwrap().is_behind
    }

    fn ask(&self, question: Question) -> Option<Answer> {
        let mut process = self.0.lock().unwrap();
        if process.loss.is_some() {
            return None;
        }
        let is_ok = !process.fails_to_compile;
        Some(match question {
            Question::Error => Answer::Error(process.errors.pop().unwrap_or(0)),
            Question::Integers(Numbers::OfPrecision { .. }) => {
                Answer::Integers(BoundedVec::try_new(vec![127, 126, 23]).unwrap())
            }
            Question::FragDataLocation { program, name } => {
                process
                    .told
                    .push(format!("where {program:?} has {:?}", name.as_str()));
                Answer::Integers(BoundedVec::try_new(vec![2]).unwrap())
            }
            Question::Integers(Numbers::OfContext {
                name: webgl::gl::MAX_PIXEL_LOCAL_STORAGE_PLANES,
            }) => Answer::Integers(BoundedVec::try_new(vec![4]).unwrap()),
            Question::Integers(Numbers::OfPlane {
                name: webgl::gl::PIXEL_LOCAL_TEXTURE_NAME,
                ..
            }) => {
                let its = process.of_plane.into_iter().collect();
                Answer::Integers(BoundedVec::try_new(its).unwrap())
            }
            Question::Integers(_) => {
                Answer::Integers(BoundedVec::try_new(vec![-1, 0, 5, 6]).unwrap())
            }
            Question::Floats(_) => {
                Answer::Floats(BoundedVec::try_new(vec![0.5, 0.0, 1.0, 0.25]).unwrap())
            }
            Question::Pixels(_) | Question::CanvasPixels(_) if process.has_no_pixels => {
                return None;
            }
            Question::Pixels(which) | Question::CanvasPixels(which) => {
                process.told.push(format!("{question:?}"));
                let mut pixels = pixels(which);
                if let Some(color) = process.colors {
                    let bytes = color.repeat(pixels.bytes.len() / 4);
                    pixels.bytes = BoundedBigBuffer::try_new(bytes).unwrap();
                }
                Answer::Pixels(pixels)
            }
            // A buffer of 16 bytes.
            Question::BufferBytes(which) => {
                process.told.push(format!("{which:?}"));
                let BytesOf { offset, bytes, .. } = which;
                let bytes = (offset + i64::from(bytes) <= 16).then(|| (1..=bytes as u8).collect());
                Answer::BufferBytes(
                    bytes.map(|bytes: Vec<u8>| BoundedBigBuffer::try_new(bytes).unwrap()),
                )
            }
            Question::Done(all) => {
                process.told.push(format!("done {:?}", &all[..]));
                let done = all.iter().map(|which| {
                    let mut done = process.done.iter();
                    done.find(|(one, _)| one == which).map(|(_, came)| *came)
                });
                let done = done.collect();
                Answer::Done(BoundedVec::try_new(done).unwrap())
            }
            Question::IsCompiled(_) | Question::IsLinked(_) => Answer::IsDone(is_ok),
            Question::Text(of) => Answer::Text(Text::new(&format!("{of:?}"))),
            // `BLEND`.
            Question::IsEnabled(capability) => Answer::IsEnabled(capability == 3042),
            Question::Compiled(_) => Answer::Compiled(Compiled {
                is_ok,
                log: Log::new("of a shader"),
            }),
            Question::Linked(_) => {
                let active = |name, kind, size, location| ActiveInfo {
                    name: BoundedString::try_new(name).unwrap(),
                    kind,
                    size,
                    location,
                };
                let attribute = active("at", 0x8B50, 1, 3);
                let uniforms = vec![
                    active("lights[0]", 0x8B52, 3, 0),
                    active("turn", 0x8B5C, 1, 5),
                    active("picture", 0x8B5E, 1, 6),
                    active("how", 0x8B65, 1, 7),
                ];
                // To a buffer each.
                let varyings = vec![
                    active("moved", 0x8B50, 1, -1),
                    active("whole", 0x1404, 1, -1),
                ];
                let own = UniformPlace {
                    block: -1,
                    offset: -1,
                    array_stride: -1,
                    matrix_stride: -1,
                    is_row_major: false,
                };
                // As if it were in the block.
                let its = UniformPlace {
                    block: 0,
                    offset: 16,
                    array_stride: 0,
                    matrix_stride: 8,
                    is_row_major: true,
                };
                let block = UniformBlock {
                    name: BoundedString::try_new("Turning").unwrap(),
                    size: 80,
                    in_vertex_shader: true,
                    in_fragment_shader: false,
                    uniforms: BoundedVec::try_new(vec![3]).unwrap(),
                };
                Answer::Linked(Linked {
                    is_ok,
                    is_valid: false,
                    log: Log::new("of a program"),
                    attributes: BoundedVec::try_new(vec![attribute]).unwrap(),
                    uniforms: BoundedVec::try_new(uniforms).unwrap(),
                    places: BoundedVec::try_new(vec![own, own, own, its]).unwrap(),
                    blocks: BoundedVec::try_new(vec![block]).unwrap(),
                    varyings: BoundedVec::try_new(varyings).unwrap(),
                    varyings_mode: 0x8C8D,
                })
            }
        })
    }

    fn loss(&self) -> Option<Loss> {
        self.0.lock().unwrap().loss
    }
}

/// A canvas that is shown past its page, with an image on it.
#[derive(Debug)]
struct Past(u64);

impl canvas::PresentedCanvas for Past {
    fn id(&self) -> u64 {
        self.0
    }

    fn image(&self) -> Option<gfx::ImageData> {
        None
    }
}

/// A frame's layout that styles nothing, and has a GPU process or none.
struct Layout {
    /// None for a worker.
    document: Option<dom::NodeId>,
    gpu: Option<Fake>,
}

impl dom_api::FrameLayout for Layout {
    fn shows(&mut self, document: dom::NodeId) -> bool {
        Some(document) == self.document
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
        wanted: Wanted,
    ) -> Result<(Box<dyn Gpu>, Created), NoContext> {
        let gpu = self.gpu.clone().ok_or(NoContext::NoGpu)?;
        let mut process = gpu.0.lock().unwrap();
        process.created.push(wanted);
        if let Some(why) = process.refuses {
            return Err(why);
        }
        process.loss = None;
        let all = Extension::ALL.iter().copied();
        let all = all.filter(|one| one.is_of(wanted.version));
        let extensions = all.filter(|one| !process.without.contains(one)).collect();
        drop(process);
        let limits = Limits {
            max_texture_size: 2048,
            max_renderbuffer_size: 2048,
            max_viewport_dims: [2048, 1024],
            max_vertex_attribs: 4,
            ..Limits::LEAST
        };
        let created = Created {
            limits,
            extensions,
            webgl_2: (wanted.version == WebGlVersion::Two).then_some(WebGl2Limits::LEAST),
            has_astc_hdr: true,
            has_coherent_planes: true,
            is_antialiased: wanted.buffer.antialias,
        };
        Ok((Box::new(gpu), created))
    }
    /// On the one that is there, or number 7.
    fn present_image(
        &mut self,
        image: &gfx::ImageData,
        on: Option<&dyn canvas::PresentedCanvas>,
    ) -> Option<Arc<dyn canvas::PresentedCanvas>> {
        let on = on.map(|on| on.id());
        let gpu = self.gpu.as_ref()?;
        let told = format!("shows {:?} on {on:?}", image.decoded?);
        gpu.0.lock().unwrap().told.push(told);
        Some(Arc::new(Past(on.unwrap_or(7))))
    }
    /// Tells what it is to be made of. It is as large as that, or 2 by 1 if a file says how
    /// large, and its bytes are 1, 2, 3 and so on, whatever is in it: but a file of nothing
    /// has no image.
    fn image_bitmap(
        &mut self,
        source: ImageBitmapSourceData,
        options: ImageBitmapOptions,
    ) -> Option<ImageBitmapData> {
        let alpha = options.premultiply_alpha;
        let others = ImageBitmapOptions {
            premultiply_alpha: alpha,
            color_space: options.color_space,
            ..Default::default()
        };
        assert_eq!(options, others);
        let of = match options.color_space {
            PredefinedColorSpace::Srgb => "",
            PredefinedColorSpace::DisplayP3 => " of DisplayP3",
        };
        let gpu = self.gpu.as_ref()?;
        gpu.0
            .lock()
            .unwrap()
            .told
            .push(format!("{source:?} as {alpha:?}{of}"));
        let size = match source {
            ImageBitmapSourceData::Encoded { bytes, .. } if (*bytes).as_ref().is_empty() => {
                return None;
            }
            ImageBitmapSourceData::Encoded { .. } => (2, 1),
            ImageBitmapSourceData::Pixels { size, .. }
            | ImageBitmapSourceData::Svg { size, .. }
            | ImageBitmapSourceData::Blank { size, .. } => size,
        };
        let bytes = (0..size.0 * size.1 * 4).map(|at| (at + 1) as u8).collect();
        let pixels = gfx::ImageData::decoded(gfx::Size::new(size.0, size.1), bytes);
        let is_premultiplied = alpha != PremultiplyAlpha::None;
        Some(ImageBitmapData::new(size, pixels, is_premultiplied, true))
    }
    fn svg_drawing(
        &mut self,
        _: &dom::Cx<'_, '_>,
        _: u64,
        size: gfx::SizeF,
    ) -> Option<canvas::image::SvgDrawing> {
        Some(canvas::image::SvgDrawing {
            record: Default::default(),
            size,
        })
    }
    /// A file that says what it was made of.
    fn encode_image(
        &mut self,
        bitmap: &canvas::export::ExportBitmap,
        encoding: canvas::export::ImageEncoding,
    ) -> Option<Vec<u8>> {
        let bytes = bitmap.pixels.pixels()?;
        let said = format!(
            "{encoding:?} {:?} {:?} {bytes:?}",
            bitmap.size, bitmap.alpha
        );
        Some(said.into_bytes())
    }
    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }
}

/// A picture of a canvas: its number, width and height. None where there is nothing on it.
type Shown = Option<(u64, u32, u32)>;

struct Page {
    engine: crate::TestEngine,
    gpu: Fake,
}

/// Reports `source`'s completion value as a string, or what it throws, `!` first.
fn reporting(source: &str) -> String {
    format!(
        "testRunner.reportHarnessResults((() => {{ try {{ return String((0, eval)({source:?})); }} \
         catch (e) {{ return '!' + e; }} }})())"
    )
}

fn script(source: &str) -> ClassicScript<'_> {
    ClassicScript {
        source,
        url: "https://example.test/",
        base_url: None,
        line: 1,
        muted: false,
        use_credentials: false,
        referrer_policy: dom::ReferrerPolicy::Default,
        nonce: "",
        parser_inserted: false,
    }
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
            document: Some(id),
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

    /// The same with a context of WebGL 2's.
    fn with_context_2() -> Self {
        let mut page = Self::new(true);
        page.eval("var c = canvas(), gl = c.getContext('webgl2'); 0");
        page
    }

    /// `source`'s completion value as a string, or what it throws, `!` first. It is a
    /// task.
    fn eval(&mut self, source: &str) -> String {
        let frame = self.engine.top_frame();
        self.engine
            .run_classic_script(frame, &script(&reporting(source)));
        self.engine.perform_microtask_checkpoint();
        self.engine.end_webgl_task();
        self.engine.take_harness_results().expect("reported")
    }

    /// What the GPU process was told since the last time.
    fn told(&self) -> Vec<String> {
        std::mem::take(&mut self.gpu.0.lock().unwrap().told)
    }

    /// The pictures that a frame shows, each with its size, and what it has the GPU process
    /// do.
    fn frame(&mut self) -> (Vec<Shown>, Vec<String>) {
        self.told();
        let shown = self.engine.dom_mut().read(|cx| {
            let drawn = cx.take_canvas_draws().into_iter();
            let shown = drawn.filter_map(|canvas| cx.show_webgl(cx.node_by_id(canvas).unwrap()));
            shown
                .map(|shown| shown.map(|(picture, size)| (picture.number, size.width, size.height)))
                .collect()
        });
        (shown, self.told())
    }

    /// `source`'s value, and what it has the GPU process do. That is also to delete what a GC
    /// finds, whenever one runs: the page is to keep, in a `var`, all that it made before.
    #[track_caller]
    fn does(&mut self, source: &str, value: &str, told: &[&str]) {
        self.told();
        assert_eq!(self.eval(source), value, "{source}");
        assert_eq!(self.told(), told, "{source}");
    }

    /// What is deleted as `source` runs and by a GC after it, of all that there is: the page
    /// can't reach it, and OpenGL doesn't use it. A GC may run at any time, in the midst of
    /// `source` as well.
    ///
    /// The page lets go of a hundred of what `make` makes after `source`: the GC that finds
    /// them has found the others.
    #[track_caller]
    fn deleted_after(&mut self, source: &str, make: &str) -> Vec<String> {
        self.told();
        assert_eq!(self.eval(&format!("{source}; 0")), "0", "{source}");
        let mut told = self.told();
        self.eval(&format!(
            "var many = []; for (let i = 0; i < 100; i++) many.push({make}); 0"
        ));
        let (made, others): (Vec<_>, Vec<_>) =
            (self.told().into_iter()).partition(|told| told.starts_with("Create"));
        assert_eq!(made.len(), 100, "{make}: {made:?}");
        told.extend(others);
        self.eval("many = undefined; 0");
        let many: Vec<_> = made
            .iter()
            .map(|made| made.replacen("Create", "Delete", 1))
            .collect();
        let of_many = |told: &[String]| told.iter().filter(|told| many.contains(told)).count();
        // A GC may free what it found on a thread of its own, after it.
        let end = Instant::now() + Duration::from_secs(30);
        while of_many(&told) < 50 && Instant::now() < end {
            self.eval("gc(); gl.isContextLost()");
            told.extend(self.told());
        }
        assert!(of_many(&told) >= 50, "{told:?}");
        // The rest of what that GC found.
        self.eval("gc(); gl.isContextLost()");
        told.extend(self.told());
        told.retain(|told| told.starts_with("Delete") && !many.contains(told));
        told
    }
}

/// Each has one of its enumeration's values, and keeps it whatever else a page gives it.
#[test]
fn colors_are_of_a_color_space() {
    for version in ["webgl", "webgl2"] {
        let mut page = Page::new(true);
        page.eval(&format!(
            "var c = canvas(), gl = c.getContext('{version}');
             var both = () => [gl.drawingBufferColorSpace, gl.unpackColorSpace].join(); 0"
        ));
        page.frame();
        page.does("both()", "srgb,srgb", &[]);
        page.does(
            "gl.drawingBufferColorSpace = gl.unpackColorSpace = 'srgb'; both()",
            "srgb,srgb",
            &[],
        );
        assert!(page.frame().0.is_empty(), "nothing is another");
        page.does(
            "gl.unpackColorSpace = 'display-p3'; both()",
            "srgb,display-p3",
            &[],
        );
        assert!(page.frame().0.is_empty(), "nor is what is on the canvas");
        page.does(
            "gl.drawingBufferColorSpace = 'display-p3';
             for (const what of ['', 'SRGB', 'rec2020', null, undefined])
                 gl.drawingBufferColorSpace = gl.unpackColorSpace = what;
             gl.getError(); both()",
            "display-p3,display-p3",
            &["DrawingBufferColorSpace(DisplayP3)"],
        );
        // There is nothing on it now, which is something else.
        assert_eq!(page.frame().0.len(), 1);
        // They stay so while the context is lost, and may be others.
        page.gpu.0.lock().unwrap().loss = Some(Loss::Gpu);
        page.eval("gl.getError()");
        page.does("both()", "display-p3,display-p3", &[]);
        page.does(
            "gl.drawingBufferColorSpace = gl.unpackColorSpace = 'srgb'; both()",
            "srgb,srgb",
            &[],
        );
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
    page.does(
        "var c = canvas(), gl = c.getContext('webgl2');
         [gl instanceof WebGL2RenderingContext, gl instanceof WebGLRenderingContext, String(gl),
          gl.canvas === c, c.getContext('webgl2') === gl, c.getContext('webgl'),
          c.getContext('experimental-webgl'), c.getContext('2d'), c.getContext('experimental-webgl2'),
          canvas().getContext('experimental-webgl2')].join()",
        "true,false,[object WebGL2RenderingContext],true,true,,,,,",
        &[],
    );
    let created = std::mem::take(&mut page.gpu.0.lock().unwrap().created);
    let one = |version, width, height| Wanted {
        version,
        size: gfx::Size::new(width, height),
        buffer: DrawingBufferAttributes::default(),
        may_take_place: true,
    };
    let (first, second) = (WebGlVersion::One, WebGlVersion::Two);
    let all = [
        one(first, 300, 150),
        one(first, 0, 7),
        one(second, 300, 150),
    ];
    assert_eq!(created, all);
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
        "alpha,true antialias,true depth,true desynchronized,false \
         failIfMajorPerformanceCaveat,false powerPreference,default premultipliedAlpha,true \
         preserveDrawingBuffer,false stencil,false"
    );
    assert_eq!(
        attributes(
            &mut page,
            "{ alpha: false, failIfMajorPerformanceCaveat: true, premultipliedAlpha: 0,
               antialias: false, depth: 0, desynchronized: true, stencil: true,
               powerPreference: 'low-power', preserveDrawingBuffer: 1, colorSpace: 'none' }"
        ),
        "alpha,false antialias,false depth,false desynchronized,false \
         failIfMajorPerformanceCaveat,true powerPreference,low-power premultipliedAlpha,false \
         preserveDrawingBuffer,true stencil,true"
    );
    assert!(
        attributes(&mut page, "{ powerPreference: 'high-performance' }")
            .contains("powerPreference,high-performance")
    );
    let created = std::mem::take(&mut page.gpu.0.lock().unwrap().created);
    let buffers: Vec<_> = created.into_iter().map(|wanted| wanted.buffer).collect();
    let as_asked_for = DrawingBufferAttributes {
        alpha: false,
        depth: false,
        stencil: true,
        antialias: false,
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
        "var kinds = [gl.createBuffer(), gl.createProgram(), gl.createShader(gl.VERTEX_SHADER),
             gl.createFramebuffer(), gl.createRenderbuffer(), gl.createTexture()];
         var all = [WebGLBuffer, WebGLProgram, WebGLShader, WebGLFramebuffer, WebGLRenderbuffer,
             WebGLTexture];
         kinds.map(o => [String(o), o instanceof WebGLObject,
             ...all.keys().filter(at => o instanceof all[at])].join()).join(' ')",
        "[object WebGLBuffer],true,0 [object WebGLProgram],true,1 [object WebGLShader],true,2 \
         [object WebGLFramebuffer],true,3 [object WebGLRenderbuffer],true,4 \
         [object WebGLTexture],true,5",
        &[
            "CreateBuffer { buffer: BufferId(1) }",
            "CreateProgram { program: ProgramId(2) }",
            "CreateShader { shader: ShaderId(3), kind: 35633 }",
            "CreateFramebuffer { framebuffer: FramebufferId(4) }",
            "CreateRenderbuffer { renderbuffer: RenderbufferId(5) }",
            "CreateTexture { texture: TextureId(6) }",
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
        (
            "gl.bindFramebuffer(gl.FRAMEBUFFER, kinds[4])",
            2,
            "WebGLFramebuffer",
        ),
        ("gl.isRenderbuffer(kinds[5])", 1, "WebGLRenderbuffer"),
        ("gl.bindTexture(gl.TEXTURE_2D, kinds[3])", 2, "WebGLTexture"),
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

/// Those of OpenGL ES that take numbers alone.
#[test]
fn how_things_are_drawn() {
    let mut page = Page::with_context();
    for (call, told) in [
        (
            "blendColor(1, 2, 3, -NaN)",
            "BlendColor { red: 1.0, green: 2.0, blue: 3.0, alpha: NaN }",
        ),
        (
            "blendEquation(gl.FUNC_SUBTRACT)",
            "BlendEquation { mode: 32778 }",
        ),
        (
            "blendEquationSeparate(1, 2)",
            "BlendEquationSeparate { rgb: 1, alpha: 2 }",
        ),
        (
            "blendFunc(gl.ONE, 2)",
            "BlendFunc { source: 1, destination: 2 }",
        ),
        (
            "blendFuncSeparate(1, 2, 3, 4)",
            "BlendFuncSeparate { source_rgb: 1, destination_rgb: 2, source_alpha: 3, destination_alpha: 4 }",
        ),
        ("clearDepth(0.5)", "ClearDepth { depth: 0.5 }"),
        ("clearStencil(-1)", "ClearStencil { stencil: -1 }"),
        (
            "colorMask(1, '', {}, 0)",
            "ColorMask([true, false, true, false])",
        ),
        ("cullFace(gl.BACK)", "CullFace { mode: 1029 }"),
        ("depthFunc(gl.LEQUAL)", "DepthFunc { function: 515 }"),
        ("depthMask(0)", "DepthMask { is_written: false }"),
        ("depthRange(0, 0.5)", "DepthRange { near: 0.0, far: 0.5 }"),
        ("disable(gl.DITHER)", "Disable { capability: 3024 }"),
        ("enable(gl.DEPTH_TEST)", "Enable { capability: 2929 }"),
        ("frontFace(gl.CW)", "FrontFace { mode: 2304 }"),
        (
            "hint(gl.GENERATE_MIPMAP_HINT, gl.NICEST)",
            "Hint { target: 33170, mode: 4354 }",
        ),
        ("lineWidth(2)", "LineWidth { width: 2.0 }"),
        (
            "polygonOffset(1, -2)",
            "PolygonOffset { factor: 1.0, units: -2.0 }",
        ),
        (
            "sampleCoverage(0.5, true)",
            "SampleCoverage { value: 0.5, inverts: true }",
        ),
        (
            "scissor(-1, 2, 3, 4)",
            "Scissor { x: -1, y: 2, width: 3, height: 4 }",
        ),
        (
            "stencilFunc(gl.ALWAYS, -1, -1)",
            "StencilFunc { function: 519, reference: -1, mask: 4294967295 }",
        ),
        (
            "stencilFuncSeparate(1, 2, 3, 4)",
            "StencilFuncSeparate { face: 1, function: 2, reference: 3, mask: 4 }",
        ),
        ("stencilMask(255)", "StencilMask { mask: 255 }"),
        (
            "stencilMaskSeparate(gl.FRONT, 1)",
            "StencilMaskSeparate { face: 1028, mask: 1 }",
        ),
        (
            "stencilOp(1, 2, 3)",
            "StencilOp { fail: 1, depth_fail: 2, depth_pass: 3 }",
        ),
        (
            "stencilOpSeparate(1, 2, 3, 4)",
            "StencilOpSeparate { face: 1, fail: 2, depth_fail: 3, depth_pass: 4 }",
        ),
    ] {
        page.does(&format!("gl.{call}"), "undefined", &[told]);
    }
    page.does(
        "[gl.isEnabled(gl.BLEND), gl.isEnabled(gl.DITHER), gl.isEnabled(1), gl.getError()].join()",
        "true,false,false,1280",
        &[],
    );
}

#[test]
fn what_get_parameter_returns() {
    let mut page = Page::with_context();
    let tells = "var tells = name => {
             const v = gl.getParameter(gl[name]);
             return `${v?.constructor.name} ${v}`;
         }; 0";
    page.eval(tells);
    for (name, told) in [
        ("VERSION", "String WebGL 1.0 (OpenGL ES 2.0 Chromium)"),
        ("MAX_VERTEX_ATTRIBS", "Number 4"),
        ("MAX_VIEWPORT_DIMS", "Int32Array 2048,1024"),
        ("ALIASED_LINE_WIDTH_RANGE", "Float32Array 1,1"),
        ("COMPRESSED_TEXTURE_FORMATS", "Uint32Array "),
        ("STENCIL_REF", "Number -1"),
        ("STENCIL_VALUE_MASK", "Number 4294967295"),
        ("DEPTH_CLEAR_VALUE", "Number 0.5"),
        ("DEPTH_TEST", "Boolean true"),
        ("COLOR_WRITEMASK", "Array true,false,true,true"),
        ("SCISSOR_BOX", "Int32Array -1,0,5,6"),
        ("COLOR_CLEAR_VALUE", "Float32Array 0.5,0,1,0.25"),
        ("ARRAY_BUFFER_BINDING", "undefined null"),
        ("ELEMENT_ARRAY_BUFFER_BINDING", "undefined null"),
        ("CURRENT_PROGRAM", "undefined null"),
        ("FRAMEBUFFER_BINDING", "undefined null"),
        ("RENDERBUFFER_BINDING", "undefined null"),
        ("TEXTURE_BINDING_2D", "undefined null"),
        ("TEXTURE_BINDING_CUBE_MAP", "undefined null"),
        ("ACTIVE_TEXTURE", "Number 33984"),
        ("UNPACK_FLIP_Y_WEBGL", "Boolean false"),
        ("PACK_ALIGNMENT", "Number 4"),
    ] {
        assert_eq!(page.eval(&format!("tells('{name}')")), told, "{name}");
    }
    page.does(
        "[gl.getError(), gl.getParameter(gl.TRIANGLES), gl.getError()].join()",
        "0,,1280",
        &[],
    );
    page.eval(
        "var [vertices, indices, program] = [gl.createBuffer(), gl.createBuffer(), gl.createProgram()];
         gl.bindBuffer(gl.ARRAY_BUFFER, vertices); gl.bindBuffer(gl.ELEMENT_ARRAY_BUFFER, indices);
         gl.linkProgram(program); gl.useProgram(program); 0",
    );
    let bound = "[gl.getParameter(gl.ARRAY_BUFFER_BINDING) === vertices,
          gl.getParameter(gl.ELEMENT_ARRAY_BUFFER_BINDING) === indices,
          gl.getParameter(gl.CURRENT_PROGRAM) === program].join()";
    page.does(bound, "true,true,true", &[]);
    page.gpu.0.lock().unwrap().loss = Some(Loss::Gpu);
    page.does(
        "gl.isContextLost(); [gl.ARRAY_BUFFER_BINDING, gl.CURRENT_PROGRAM, gl.VERSION, gl.VIEWPORT]
             .map(name => gl.getParameter(name)).join()",
        ",,,",
        &[],
    );
}

/// The GPU begins with what a task drew: as a frame shows it, or else at the task's end, but
/// not twice.
#[test]
fn the_gpu_begins_with_what_no_frame_shows() {
    let mut page = Page::with_context();
    let shown = page.engine.dom_mut().read(|cx| cx.take_canvas_draws());
    let [shown] = shown[..] else {
        panic!("{shown:?}")
    };
    page.eval("var other = canvas().getContext('webgl'); 0");
    let mut submits = |shows: bool| {
        let submitted = |page: &Page| page.gpu.0.lock().unwrap().submitted;
        let before = submitted(&page);
        page.told();
        let frame = page.engine.top_frame();
        let draws = script("gl.clear(1); other.clear(1)");
        page.engine.run_classic_script(frame, &draws);
        // As a frame does after its callbacks, and it has yet to show anything.
        page.engine.send_webgl_commands();
        assert_eq!(page.told(), ["Clear { mask: 1 }"; 2]);
        assert_eq!(submitted(&page), before);
        if shows {
            let picture = page
                .engine
                .dom_mut()
                .read(|cx| cx.show_webgl(cx.node_by_id(shown).unwrap()));
            assert!(picture.unwrap().is_some());
        }
        page.engine.end_webgl_task();
        page.engine.end_webgl_task();
        submitted(&page) - before
    };
    assert_eq!(submits(true), 1);
    assert_eq!(submits(false), 2);
}

/// A canvas asks for a frame as something is drawn on it, and that shows it: once.
#[test]
fn a_frame_shows_what_was_drawn_since_the_last() {
    let mut page = Page::with_context();
    let nothing = (vec![], vec![]);
    // It is there with nothing on it.
    let first = (vec![Some((1, 300, 150))], vec!["picture 1".to_owned()]);
    assert_eq!(page.frame(), first);
    assert_eq!(page.frame(), nothing);
    for source in [
        "gl.clear(1)",
        "gl.drawArrays(gl.TRIANGLES, 0, 3)",
        "gl.drawElements(gl.TRIANGLES, 3, gl.UNSIGNED_BYTE, 0)",
        "gl.clear(1); gl.clear(2); gl.drawArrays(gl.TRIANGLES, 0, 3)",
        "c.height = 151",
    ] {
        let version = |page: &mut Page| page.engine.dom_mut().read(|cx| cx.canvas_draws_version());
        let before = version(&mut page);
        page.eval(source);
        assert_ne!(version(&mut page), before, "{source}");
        let (shown, _) = page.frame();
        assert!(matches!(shown[..], [Some(_)]), "{source}: {shown:?}");
        assert_eq!(page.frame(), nothing, "{source}");
    }
    for source in [
        "gl.clearColor(1, 1, 1, 1); gl.viewport(0, 0, 1, 1); var b = gl.createBuffer(); gl.flush()",
        "c.height = 151",
    ] {
        page.eval(source);
        assert_eq!(page.frame(), nothing, "{source}");
    }
    page.gpu.0.lock().unwrap().loss = Some(Loss::Gpu);
    page.eval("gl.clear(1)");
    assert_eq!(page.frame(), (vec![None], vec![]));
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
        ("2 ** 31 - 1", (1 << 31) - 1),
        ("2 ** 63", i64::MIN),
        ("2 ** 64 + 4096", 4096),
        ("-(2 ** 64) - 4096", -4096),
        ("{ valueOf: () => 7 }", 7),
    ] {
        let source = format!("gl.bufferData(gl.ARRAY_BUFFER, {size}, gl.STATIC_DRAW)");
        page.does(&source, "undefined", &[&of_size(sent)]);
    }
    for too_large in ["2 ** 31", "2 ** 53", "-(2 ** 63) - 4096"] {
        let source =
            format!("gl.bufferData(gl.ARRAY_BUFFER, {too_large}, gl.STATIC_DRAW); gl.getError()");
        page.does(&source, "1282", &[]);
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
    page.does(&pointer(0, "2 ** 31"), "1282", &[]);
    page.does(&pointer(0, "2 ** 31 - 1"), "0", &[&sent(0, 0x7FFF_FFFF)]);
    // What is wrong with it is told in this order, whatever is bound.
    page.eval("gl.bindBuffer(gl.ARRAY_BUFFER, null); 0");
    page.does(&pointer(4, "-1"), "1281", &[]);
    page.does(&pointer(0, "-1"), "1281", &[]);
    page.eval("gl.bindBuffer(gl.ARRAY_BUFFER, b); 0");
    page.does(
        "gl.enableVertexAttribArray(3); gl.disableVertexAttribArray(1)",
        "undefined",
        &[
            "EnableVertexAttribArray { index: 3 }",
            "DisableVertexAttribArray { index: 1 }",
        ],
    );
    // Those that no buffer is read for: what a page leaves out is 0, the last 1.
    let sent = |[x, y, z, w]: [f32; 4]| {
        format!("VertexAttrib4f {{ index: 2, x: {x:?}, y: {y:?}, z: {z:?}, w: {w:?} }}")
    };
    for (count, wanted) in [
        (1, [0.5, 0.0, 0.0, 1.0]),
        (2, [0.5, 2.0, 0.0, 1.0]),
        (3, [0.5, 2.0, 3.0, 1.0]),
        (4, [0.5, 2.0, 3.0, 4.0]),
    ] {
        let numbers = &"0.5, 2, 3, 4"[..[3, 6, 9, 12][count - 1]];
        page.does(
            &format!("gl.vertexAttrib{count}f(2, {numbers})"),
            "undefined",
            &[&sent(wanted)],
        );
        page.does(
            &format!(
                "gl.vertexAttrib{count}fv(2, [{numbers}, 9]);
                 gl.vertexAttrib{count}fv(2, new Float32Array([{numbers}]))"
            ),
            "undefined",
            &[&sent(wanted), &sent(wanted)],
        );
        page.does(
            &format!("gl.vertexAttrib{count}fv(2, [{numbers}].slice(1)); gl.getError()"),
            "1281",
            &[],
        );
    }
}

#[test]
fn what_is_drawn_by_indices() {
    let mut page = Page::with_context();
    let sent =
        |offset: u32| format!("DrawElements {{ mode: 4, count: 6, kind: 5123, offset: {offset} }}");
    for (offset, error, told) in [
        ("12", "0", vec![sent(12)]),
        ("2 ** 31 - 1", "0", vec![sent(0x7FFF_FFFF)]),
        ("-1", "1281", vec![]),
        ("2 ** 31", "1282", vec![]),
    ] {
        let source =
            format!("gl.drawElements(gl.TRIANGLES, 6, gl.UNSIGNED_SHORT, {offset}); gl.getError()");
        let told: Vec<_> = told.iter().map(String::as_str).collect();
        page.does(&source, error, &told);
    }
}

#[test]
fn what_is_told_of_buffers_and_attributes() {
    let mut page = Page::with_context();
    page.eval(
        "var b = gl.createBuffer(); gl.bindBuffer(gl.ARRAY_BUFFER, b);
         gl.vertexAttribPointer(2, 1, gl.FLOAT, false, 0, 0);
         gl.vertexAttribPointer(3, 1, gl.FLOAT, true, 0, 0);
         gl.bindBuffer(gl.ARRAY_BUFFER, null);
         var of = (index, name) => gl.getVertexAttrib(index, gl['VERTEX_ATTRIB_ARRAY_' + name]);
         var told = v => `${v?.constructor.name} ${v}`; 0",
    );
    for (source, wanted) in [
        ("of(2, 'BUFFER_BINDING') === b", "true"),
        ("of(1, 'BUFFER_BINDING')", "null"),
        ("told(of(2, 'ENABLED'))", "Boolean true"),
        ("[0, 2, 3].map(index => of(index, 'NORMALIZED')).join()", "false,false,true"),
        ("told(of(2, 'TYPE'))", "Number 4294967295"),
        ("told(of(2, 'STRIDE'))", "Number -1"),
        (
            "told(gl.getVertexAttrib(2, gl.CURRENT_VERTEX_ATTRIB))",
            "Float32Array 0.5,0,1,0.25",
        ),
        (
            "told(gl.getBufferParameter(gl.ARRAY_BUFFER, gl.BUFFER_SIZE))",
            "Number -1",
        ),
        ("gl.getVertexAttribOffset(2, gl.VERTEX_ATTRIB_ARRAY_POINTER)", "-1"),
        ("gl.getError()", "0"),
        ("of(4, 'BUFFER_BINDING') + ',' + gl.getError()", "null,1281"),
        ("of(4, 'SIZE') + ',' + gl.getError()", "null,1281"),
        ("of(4, 'NORMALIZED') + ',' + gl.getError()", "null,1281"),
        ("gl.getVertexAttrib(0, 1) + ',' + gl.getError()", "null,1280"),
        (
            "gl.getBufferParameter(gl.ARRAY_BUFFER, 1) + ',' + gl.getError()",
            "null,1280",
        ),
        (
            "var p = gl.getShaderPrecisionFormat(gl.VERTEX_SHADER, gl.HIGH_FLOAT);
             [p instanceof WebGLShaderPrecisionFormat, p, p.rangeMin, p.rangeMax, p.precision].join()",
            "true,[object WebGLShaderPrecisionFormat],127,126,23",
        ),
        (
            "gl.getShaderPrecisionFormat(1, gl.HIGH_FLOAT) + ',' + gl.getError()",
            "null,1280",
        ),
    ] {
        page.does(source, wanted, &[]);
    }
    page.gpu.0.lock().unwrap().loss = Some(Loss::Gpu);
    page.does(
        "gl.isContextLost(); [of(2, 'BUFFER_BINDING'), of(2, 'TYPE'), of(3, 'NORMALIZED'),
          gl.getBufferParameter(gl.ARRAY_BUFFER, gl.BUFFER_SIZE), gl.getVertexAttribOffset(2, 1),
          gl.getShaderPrecisionFormat(gl.VERTEX_SHADER, gl.HIGH_FLOAT)].map(String).join()",
        "null,null,null,null,0,null",
        &[],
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
    let deleted = page.deleted_after(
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
             // In a unit that isn't active any more, and what a framebuffer has that isn't
             // bound, but kept by the page.
             gl.activeTexture(gl.TEXTURE3);
             gl.bindTexture(gl.TEXTURE_2D, gl.createTexture());
             gl.bindTexture(gl.TEXTURE_CUBE_MAP, gl.createTexture());
             gl.activeTexture(gl.TEXTURE0);
             const framebuffer = () => {
                 const f = gl.createFramebuffer(), t = gl.createTexture(), r = gl.createRenderbuffer();
                 gl.bindFramebuffer(gl.FRAMEBUFFER, f);
                 gl.bindTexture(gl.TEXTURE_2D, t);
                 gl.framebufferTexture2D(gl.FRAMEBUFFER, gl.COLOR_ATTACHMENT0, gl.TEXTURE_2D, t, 0);
                 gl.bindTexture(gl.TEXTURE_2D, null);
                 gl.bindRenderbuffer(gl.RENDERBUFFER, r);
                 gl.framebufferRenderbuffer(gl.FRAMEBUFFER, gl.DEPTH_ATTACHMENT, gl.RENDERBUFFER, r);
                 return f;
             };
             globalThis.kept = framebuffer();
             framebuffer();
             gl.bindRenderbuffer(gl.RENDERBUFFER, gl.createRenderbuffer());
         })()",
        "gl.createBuffer()",
    );
    assert!(deleted.is_empty(), "{deleted:?}");
    // Deleted by the page, a buffer is bound no more.
    page.does(
        "var b = gl.createBuffer(); gl.bindBuffer(gl.ARRAY_BUFFER, b); gl.deleteBuffer(b);
         gl.vertexAttribPointer(0, 1, gl.FLOAT, false, 0, 4); [gl.getError(), gl.isBuffer(b)].join()",
        "1282,false",
        &[
            "CreateBuffer { buffer: BufferId(116) }",
            "BindBuffer { target: 34962, buffer: Some(BufferId(116)) }",
            "DeleteBuffer { buffer: BufferId(116) }",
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
        "false,38,",
        &[],
    );
    page.gpu.0.lock().unwrap().loss = Some(Loss::Gpu);
    page.does(
        "[gl.isContextLost(), gl.getContextAttributes(), gl.getSupportedExtensions(),
          gl.createBuffer(), gl.createProgram(), gl.createShader(gl.VERTEX_SHADER),
          gl.createFramebuffer(), gl.createRenderbuffer(), gl.createTexture(),
          gl.createShader(1), gl.getAttachedShaders(p), gl.getProgramInfoLog(p), gl.getProgramParameter(p, gl.LINK_STATUS),
          gl.getShaderInfoLog(s), gl.getShaderParameter(s, gl.COMPILE_STATUS), gl.getShaderSource(s),
          gl.drawingBufferWidth, gl.drawingBufferHeight, gl.getAttribLocation(p, 'at'),
          gl.isBuffer(b), gl.getError(), gl.getError()].map(String).join()",
        "true,null,null,[object WebGLBuffer],[object WebGLProgram],[object WebGLShader],\
         [object WebGLFramebuffer],[object WebGLRenderbuffer],[object WebGLTexture],\
         null,null,null,null,null,null,null,0,0,-1,false,37442,0",
        &[],
    );
    page.does("c.getContext('webgl') === gl", "true", &[]);
}
