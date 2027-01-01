//! Reads a picture that is only on the GPU back into memory: one that a decoder
//! left there, for a script that draws it on a canvas (Chromium's
//! `RasterInterface::ReadbackYUVPixelsAsync`, for a `media::VideoFrame` of
//! textures), one that WebGL drew, for a thread that has no hold on the
//! context (`ReadbackARGBPixelsAsync`), or what a 2D canvas has on it.
//!
//! Each of its planes is drawn into a texture of Viz's own, and copied from
//! there: what is around the picture in the decoder's textures stays behind, and
//! those are only ever sampled, whatever kind they are.

use std::any::Any;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, PoisonError, Weak};
use std::time::Duration;

use gfx::{PredefinedColorSpace, Rect, Size};
use protocol::BoundedBigBuffer;
use protocol::gpu_raster::{CanvasRead, CanvasRows, GpuRasterClient, MAX_READ_BYTES};
use protocol::viz::{YuvColorSpace, chroma_size};

use crate::decoded_pictures::DecodingDevice;
use crate::display::SharedImageHandle;
use crate::gpu_context::GpuContext;
use crate::video::{PictureArea, PlaneConfig, VideoPicture};
use crate::wgpu_renderer::{AlphaType, SurfaceOrigin, VideoImageBacking, uploaded};

/// How often it is seen whether the GPU is done: it takes a millisecond or
/// two.
const LOOK_EVERY: Duration = Duration::from_micros(200);

/// What a plane's rows are a multiple of bytes apart in the buffer that the GPU
/// copies them into, and what it starts at a multiple of: Direct3D copies
/// anywhere else by way of another buffer.
const ROW_ALIGNMENT: u32 = wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
const PLANE_ALIGNMENT: u64 = 512;

/// The shaders that draw a plane as it is, sample for sample.
const WGSL: &str = r#"
@group(0) @binding(0) var y_plane: texture_2d<f32>;
@group(0) @binding(1) var uv_plane: texture_2d<f32>;

// Where the picture starts in the plane of Y (xy), and in that of U and V (zw). Of colors:
// the first row that is drawn (y), and which way the next is (w).
@group(1) @binding(0) var<uniform> corner: vec4<i32>;

@group(0) @binding(0) var colors: texture_2d<f32>;

// One triangle, over all that is drawn into.
@vertex
fn vs_all(@builtin(vertex_index) index: u32) -> @builtin(position) vec4<f32> {
    let at = vec2<f32>(f32(index & 1u), f32(index >> 1u));
    return vec4<f32>(at.x * 4.0 - 1.0, 1.0 - at.y * 4.0, 0.0, 1.0);
}

@fragment
fn fs_y(@builtin(position) at: vec4<f32>) -> @location(0) vec4<f32> {
    let y = textureLoad(y_plane, vec2<i32>(at.xy) + corner.xy, 0).r;
    return vec4<f32>(y, 0.0, 0.0, 1.0);
}

@fragment
fn fs_u(@builtin(position) at: vec4<f32>) -> @location(0) vec4<f32> {
    let u = textureLoad(uv_plane, vec2<i32>(at.xy) + corner.zw, 0).r;
    return vec4<f32>(u, 0.0, 0.0, 1.0);
}

@fragment
fn fs_v(@builtin(position) at: vec4<f32>) -> @location(0) vec4<f32> {
    let v = textureLoad(uv_plane, vec2<i32>(at.xy) + corner.zw, 0).g;
    return vec4<f32>(v, 0.0, 0.0, 1.0);
}

@fragment
fn fs_colors(@builtin(position) at: vec4<f32>) -> @location(0) vec4<f32> {
    let texel = vec2<i32>(at.xy);
    return textureLoad(colors, vec2<i32>(texel.x, corner.y + texel.y * corner.w), 0);
}
"#;

/// What draws the planes, on one device: made as the first is read, which few
/// pages ever do.
pub(crate) struct PlanePipelines {
    corner_layout: wgpu::BindGroupLayout,
    /// Y's, U's and V's.
    pipelines: [wgpu::RenderPipeline; 3],
    /// That of a picture of colors.
    of_colors: wgpu::RenderPipeline,
}

impl PlanePipelines {
    pub(crate) fn new(
        device: &wgpu::Device,
        planes_layout: &wgpu::BindGroupLayout,
        colors_layout: &wgpu::BindGroupLayout,
    ) -> Self {
        let corner_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("viz picture corner bgl"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            }],
        });
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("viz picture planes shader"),
            source: wgpu::ShaderSource::Wgsl(WGSL.into()),
        });
        let pipeline = |picture_layout, entry_point, format: wgpu::TextureFormat| {
            let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("viz picture planes layout"),
                bind_group_layouts: &[Some(picture_layout), Some(&corner_layout)],
                immediate_size: 0,
            });
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some("viz picture plane pipeline"),
                layout: Some(&layout),
                vertex: wgpu::VertexState {
                    module: &module,
                    entry_point: Some("vs_all"),
                    compilation_options: Default::default(),
                    buffers: &[],
                },
                primitive: wgpu::PrimitiveState::default(),
                depth_stencil: None,
                multisample: wgpu::MultisampleState::default(),
                fragment: Some(wgpu::FragmentState {
                    module: &module,
                    entry_point: Some(entry_point),
                    compilation_options: Default::default(),
                    targets: &[Some(format.into())],
                }),
                multiview_mask: None,
                cache: None,
            })
        };
        let of_plane = |entry| pipeline(planes_layout, entry, wgpu::TextureFormat::R8Unorm);
        Self {
            pipelines: ["fs_y", "fs_u", "fs_v"].map(of_plane),
            of_colors: pipeline(colors_layout, "fs_colors", COLORS_FORMAT),
            corner_layout,
        }
    }

    fn corner(&self, gpu: &GpuContext, corner: [i32; 4]) -> wgpu::BindGroup {
        let uniform = gpu.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("viz picture corner"),
            size: size_of_val(&corner) as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        gpu.queue
            .write_buffer(&uniform, 0, bytemuck::cast_slice(&corner));
        gpu.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("viz picture corner bg"),
            layout: &self.corner_layout,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: uniform.as_entire_binding(),
            }],
        })
    }
}

/// What the rows of a picture of colors are drawn into: RGBA of a byte each.
const COLORS_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8Unorm;
const COLORS_BYTES: u32 = 4;

/// Has the GPU draw something of a picture and copy it into a buffer, which the CPU reads
/// once that is done.
struct Copying<'a> {
    gpu: &'a GpuContext,
    encoder: wgpu::CommandEncoder,
    buffer: wgpu::Buffer,
}

impl<'a> Copying<'a> {
    /// Into a buffer of `len` bytes.
    fn new(gpu: &'a GpuContext, len: u64) -> Self {
        let buffer = gpu.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("viz picture samples"),
            size: len,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let described = wgpu::CommandEncoderDescriptor {
            label: Some("viz picture"),
        };
        Self {
            gpu,
            encoder: gpu.device.create_command_encoder(&described),
            buffer,
        }
    }

    /// `rows` are what `pipeline`, which draws in `format`, draws of `picture` from `corner`
    /// on.
    fn draw(
        &mut self,
        rows: &PlaneRows,
        format: wgpu::TextureFormat,
        pipeline: &wgpu::RenderPipeline,
        [picture, corner]: [&wgpu::BindGroup; 2],
    ) {
        let texture = self.gpu.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("viz picture plane"),
            size: wgpu::Extent3d {
                width: rows.size.width,
                height: rows.size.height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
        let described = wgpu::RenderPassDescriptor {
            label: Some("viz picture plane"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &view,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                    store: wgpu::StoreOp::Store,
                },
            })],
            ..Default::default()
        };
        let mut pass = self.encoder.begin_render_pass(&described);
        pass.set_pipeline(pipeline);
        pass.set_bind_group(0, picture, &[]);
        pass.set_bind_group(1, corner, &[]);
        pass.draw(0..3, 0..1);
        drop(pass);
        self.encoder.copy_texture_to_buffer(
            texture.as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &self.buffer,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: rows.offset,
                    bytes_per_row: Some(rows.stride),
                    rows_per_image: None,
                },
            },
            texture.size(),
        );
    }

    fn submit(self) -> wgpu::Buffer {
        let submitting = self.gpu.submit_lock.lock();
        let _submitting = submitting.unwrap_or_else(PoisonError::into_inner);
        self.gpu.queue.submit([self.encoder.finish()]);
        self.buffer
    }
}

/// What the GPU has put in `buffer` once it has done all that it was given till now. `None`
/// if the device is lost, or fails it.
fn wait_for(gpu: &Arc<GpuContext>, buffer: &wgpu::Buffer) -> Option<wgpu::BufferView> {
    let is_mapped = Arc::new(std::sync::OnceLock::new());
    let says = Arc::clone(&is_mapped);
    buffer.map_async(wgpu::MapMode::Read, .., move |mapped| {
        says.set(mapped.is_ok()).ok();
    });
    let device = DecodingDevice::of(Arc::clone(gpu));
    // Not by a wait of wgpu's: Viz can't show a frame during one. Whether the
    // device is lost is asked too, so as not to rely on what wgpu does then with
    // what waits to be mapped.
    while is_mapped.get().is_none() {
        if device.is_lost() || device.device().poll(wgpu::PollType::Poll).is_err() {
            return None;
        }
        std::thread::sleep(LOOK_EVERY);
    }
    // What a lost device was given counts as done, but isn't mapped.
    if is_mapped.get() != Some(&true) {
        return None;
    }
    buffer.get_mapped_range(..).ok()
}

/// Some rows of a picture of colors.
pub(crate) struct Rows {
    /// The whole picture's.
    pub(crate) size: Size,
    pub(crate) is_premultiplied: bool,
    pub(crate) color_space: PredefinedColorSpace,
    /// RGBA of a byte each, the uppermost row first, with nothing between them.
    pub(crate) bytes: Vec<u8>,
    /// There are none below them.
    pub(crate) are_last: bool,
}

/// The rows of `image`, which isn't a video's picture, from `from` on, counted from the
/// uppermost: as many as go into `limit` bytes. `None` if there are none, if the image isn't on
/// `gpu`, or if that is lost or fails it.
///
/// Waits for the GPU, as [`PictureToRead::read`] does.
pub(crate) fn read_rows(
    gpu: &Arc<GpuContext>,
    image: &SharedImageHandle,
    from: u32,
    limit: usize,
) -> Option<Rows> {
    let _span = trace_event::trace_event!("PictureReader::ReadRows");
    let picture = uploaded(gpu, image)?;
    let Size { width, height } = picture.size;
    let row = width.checked_mul(COLORS_BYTES)?;
    let left = height.checked_sub(from).filter(|&left| left > 0)?;
    let that_fit = limit.checked_div(usize::try_from(row).ok()?)?;
    let count = left.min(u32::try_from(that_fit).unwrap_or(u32::MAX));
    let rows = PlaneRows {
        size: Size::new(width, count),
        offset: 0,
        stride: row.checked_next_multiple_of(ROW_ALIGNMENT)?,
    };
    let len = u64::from(rows.stride).checked_mul(count.into())?;
    let first = i32::try_from(from).ok()?;
    let [first, next] = match picture.origin {
        SurfaceOrigin::TopLeft => [first, 1],
        // The uppermost is its last.
        SurfaceOrigin::BottomLeft => {
            let last = i32::try_from(height).ok()?.checked_sub(1)?;
            [last.checked_sub(first)?, -1]
        }
    };
    let (buffer, error) = gpu.scoped("reading a picture of colors", || {
        let pipelines = gpu.plane_pipelines();
        let corner = pipelines.corner(gpu, [0, first, 0, next]);
        let mut copying = Copying::new(gpu, len);
        copying.draw(
            &rows,
            COLORS_FORMAT,
            &pipelines.of_colors,
            [&picture.bind_group, &corner],
        );
        copying.submit()
    });
    if error.is_some() {
        return None;
    }
    let mapped = wait_for(gpu, &buffer)?;
    let mut bytes = Vec::with_capacity(limit.min(mapped.len()));
    rows.append_to(&mut bytes, &mapped, row)?;
    Some(Rows {
        size: picture.size,
        is_premultiplied: picture.alpha_type == AlphaType::Premultiplied,
        color_space: picture.color_space,
        bytes,
        are_last: count == left,
    })
}

/// A process reads rows of a canvas's picture, and is given them, if any, as this is
/// dropped: whatever comes of it, it doesn't wait for ever.
pub struct CanvasReading {
    read: CanvasRead,
    rows: Option<Vec<u8>>,
    client: GpuRasterClient,
    is_reading: Arc<AtomicBool>,
}

impl CanvasReading {
    /// `is_reading` is set, until `client` is given them.
    pub(crate) fn new(
        read: CanvasRead,
        client: GpuRasterClient,
        is_reading: Arc<AtomicBool>,
    ) -> Self {
        Self {
            read,
            rows: None,
            client,
            is_reading,
        }
    }

    /// Reads them of `picture`, once `gpu` has drawn that, on a thread of its own, as it
    /// waits for the GPU.
    pub(crate) fn start(self, gpu: &Arc<GpuContext>, picture: &SharedImageHandle) {
        let (gpu, picture) = (Arc::clone(gpu), Arc::clone(picture));
        let thread = std::thread::Builder::new().name("CanvasReadback".into());
        let spawned = thread.spawn(move || {
            let rows = read_rows(&gpu, &picture, self.read.from, MAX_READ_BYTES);
            self.done(rows.map(|rows| rows.bytes));
        });
        if let Err(error) = spawned {
            tracing::warn!(%error, "viz: no thread to read a canvas");
        }
    }

    pub(crate) fn done(mut self, rows: Option<Vec<u8>>) {
        self.rows = rows;
    }
}

impl Drop for CanvasReading {
    fn drop(&mut self) {
        let rows = self.rows.take();
        // Before it hears, as it may ask for the next at once.
        self.is_reading.store(false, Ordering::Release);
        self.client.give(CanvasRows {
            read: self.read,
            rows: rows.and_then(|rows| BoundedBigBuffer::try_new(rows).ok()),
        });
    }
}

/// A plane's rows in the buffer that they are copied into.
struct PlaneRows {
    size: Size,
    offset: u64,
    stride: u32,
}

impl PlaneRows {
    /// Appends them to `all`, as they are in `buffer`, the first `row` bytes of each: `None`
    /// if they aren't there.
    fn append_to(&self, all: &mut Vec<u8>, buffer: &[u8], row: u32) -> Option<()> {
        let [stride, row, count] = [self.stride, row, self.size.height].map(usize::try_from);
        let rows = buffer.get(usize::try_from(self.offset).ok()?..)?;
        for its in rows.chunks(stride.ok()?).take(count.ok()?) {
            all.extend_from_slice(its.get(..row.ok()?)?);
        }
        Some(())
    }
}

/// Where the planes of a picture of `size` go in a buffer, and how long that
/// is.
fn rows_of(size: Size) -> Option<([PlaneRows; 3], u64)> {
    let mut end = 0_u64;
    let mut place = |size: Size| {
        let stride = size.width.checked_next_multiple_of(ROW_ALIGNMENT)?;
        let offset = end.checked_next_multiple_of(PLANE_ALIGNMENT)?;
        let bytes = u64::from(stride).checked_mul(u64::from(size.height))?;
        end = offset.checked_add(bytes)?;
        Some(PlaneRows {
            size,
            offset,
            stride,
        })
    };
    let chroma = chroma_size(size);
    let planes = [place(size)?, place(chroma)?, place(chroma)?];
    Some((planes, end))
}

/// A picture that a decoder left on the GPU, which the decoder doesn't have back
/// while this is there.
#[derive(Clone)]
pub(crate) struct PictureToRead {
    /// The device it is on.
    pub(crate) gpu: Weak<GpuContext>,
    pub(crate) bind_group: wgpu::BindGroup,
    pub(crate) area: PictureArea,
    pub(crate) held: HeldPicture,
}

/// What a decoder doesn't have a picture back for.
#[derive(Clone)]
pub(crate) enum HeldPicture {
    /// It has it back as soon as nobody holds this.
    ByItself(Arc<dyn Any + Send + Sync>),
    /// An image of it, which sees to it by itself that the GPU has read it before.
    ByImage(Arc<VideoImageBacking>),
}

impl PictureToRead {
    /// What it is drawn by on `gpu`, if it is there: its samples stand for what `color_space`
    /// says.
    pub(crate) fn on(&self, gpu: &GpuContext, color_space: YuvColorSpace) -> Option<VideoPicture> {
        std::ptr::eq(self.gpu.as_ptr(), gpu).then(|| VideoPicture {
            config: PlaneConfig::Nv12,
            bind_group: self.bind_group.clone(),
            area: self.area,
            color_space,
        })
    }

    /// Lets go of it: the decoder has it back once `gpu`, which it is on, has done all that was
    /// submitted till now.
    pub(crate) fn drop_once_read(self, gpu: &GpuContext) {
        match self.held {
            HeldPicture::ByItself(held) => gpu.drop_once_read(held),
            // Not once the GPU has read it: whoever finds that may be submitting, and an image
            // waits for its turn to submit as it goes, for good then.
            HeldPicture::ByImage(image) => drop(image),
        }
    }

    /// Its samples of Y, then those of U, and those of V: each plane's rows from
    /// the top, with nothing between them. `None` if the device is lost, or
    /// fails it.
    ///
    /// Waits for the GPU, which has to be through with what it was given before:
    /// not for a thread that has more to do.
    pub(crate) fn read(self) -> Option<Vec<u8>> {
        let _span = trace_event::trace_event!("PictureToRead::Read");
        let gpu = self.gpu.upgrade()?;
        let Rect { width, height, .. } = self.area.visible_rect();
        let (planes, len) = rows_of(Size::new(width, height))?;
        let (buffer, error) = gpu.scoped("reading a decoded picture", || {
            self.copy(&gpu, &planes, len)
        });
        if error.is_some() {
            return None;
        }
        let mapped = wait_for(&gpu, &buffer)?;
        let mut samples = Vec::with_capacity(mapped.len());
        for rows in planes {
            rows.append_to(&mut samples, &mapped, rows.size.width)?;
        }
        Some(samples)
    }

    /// Has the GPU copy the samples into a buffer of `len` bytes, each plane where
    /// `planes` says.
    fn copy(&self, gpu: &GpuContext, planes: &[PlaneRows; 3], len: u64) -> wgpu::Buffer {
        let pipelines = gpu.plane_pipelines();
        let Rect { x, y, .. } = self.area.visible_rect();
        // Each sample of U and of V is two pixels wide and high.
        let corner = pipelines.corner(gpu, [x, y, x.div_euclid(2), y.div_euclid(2)]);
        let mut copying = Copying::new(gpu, len);
        for (rows, pipeline) in planes.iter().zip(&pipelines.pipelines) {
            let format = wgpu::TextureFormat::R8Unorm;
            copying.draw(rows, format, pipeline, [&self.bind_group, &corner]);
        }
        copying.submit()
    }
}
