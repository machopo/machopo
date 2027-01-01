//! What a context draws on while its page has bound no framebuffer of its own (Chromium's
//! `DrawingBuffer`, which is in the page's process and has the same done from there).

use std::mem::replace;

use gfx::{PredefinedColorSpace, Size};
use gl_angle::{Current, WebGl, gl};
use protocol::webgl::{DrawingBufferAttributes, Limits};

use super::context::{Over, lost};
use super::{Picture, Pictures};
use crate::display::SharedImageHandle;

/// How many samples a pixel has where the page wants smooth edges: as many as with the
/// other engines, or as many as there can be.
const SAMPLES: i32 = 4;

pub(super) struct DrawingBuffer {
    attributes: DrawingBufferAttributes,
    limits: Limits,
    size: Size,
    pictures: Pictures,
    /// Has the colors that are shown next.
    picture: Picture,
    /// What those stand for.
    color_space: PredefinedColorSpace,
    /// What the page draws to, unless it has bound one of its own.
    framebuffer: u32,
    /// The page's own that it draws to and that it reads, while one is bound for that.
    draws_to: Option<u32>,
    reads_from: Option<u32>,
    /// The colors are drawn to these, if the page has several samples a pixel, and else to
    /// the picture.
    samples: Option<Samples>,
    /// A renderbuffer with the depths and the stencils, or the one of them that the page
    /// wants.
    depth_stencil: Option<u32>,
    /// Which of the colors the page has written, of the first that a shader's go to: the
    /// canvas has no others.
    color_mask: [bool; 4],
    /// Each that a shader's colors go to has a mask of its own, and not all of them one.
    has_masks: bool,
    /// The page's framebuffer may have pixel local storage that began.
    has_local_storage: bool,
    /// Whether a shader's color goes to the canvas at all, and whether there are any to read:
    /// where it is `GL_BACK` that the page has it draw to and read, and not `GL_NONE`.
    is_drawn: bool,
    is_read: bool,
}

/// Several of each pixel, in a renderbuffer. The picture gets their mean once it is to be
/// shown, by a framebuffer of its own.
#[derive(Clone, Copy)]
struct Samples {
    count: i32,
    renderbuffer: u32,
    resolved: u32,
}

/// What decides how OpenGL clears, but for which colors are written.
#[derive(Clone, Copy)]
struct Clearing {
    color: [f32; 4],
    depth: f32,
    stencil: i32,
    is_depth_written: bool,
    stencil_mask: u32,
    has_scissors: bool,
    /// Nothing is drawn, nor cleared: only WebGL 2 can have it so.
    is_discarded: bool,
}

impl Clearing {
    /// As the page has it.
    fn of(gl: &mut Current<'_>) -> Self {
        let mut color = [0.0; 4];
        let mut depth = [0.0];
        gl.get_floats(gl::GL_COLOR_CLEAR_VALUE, &mut color);
        gl.get_floats(gl::GL_DEPTH_CLEAR_VALUE, &mut depth);
        let [depth] = depth;
        let [stencil, is_depth_written, stencil_mask] = [
            gl::GL_STENCIL_CLEAR_VALUE,
            gl::GL_DEPTH_WRITEMASK,
            gl::GL_STENCIL_WRITEMASK,
        ]
        .map(|name| integer(gl, name));
        Self {
            color,
            depth,
            stencil,
            is_depth_written: is_depth_written != 0,
            stencil_mask: stencil_mask.cast_unsigned(),
            has_scissors: gl.is_enabled(gl::GL_SCISSOR_TEST),
            is_discarded: gl.webgl() == WebGl::Two && gl.is_enabled(gl::GL_RASTERIZER_DISCARD),
        }
    }

    fn set(self, gl: &mut Current<'_>) {
        let [red, green, blue, alpha] = self.color;
        gl.clear_color(red, green, blue, alpha);
        gl.clear_depth(self.depth);
        gl.clear_stencil(self.stencil);
        gl.depth_mask(self.is_depth_written);
        // What is cleared goes by this one, whichever way things face.
        gl.stencil_mask_separate(gl::GL_FRONT, self.stencil_mask);
        turn(gl, gl::GL_SCISSOR_TEST, self.has_scissors);
        if gl.webgl() == WebGl::Two {
            turn(gl, gl::GL_RASTERIZER_DISCARD, self.is_discarded);
        }
    }
}

fn turn(gl: &mut Current<'_>, capability: u32, is_on: bool) {
    if is_on {
        gl.enable(capability);
    } else {
        gl.disable(capability);
    }
}

fn integer(gl: &mut Current<'_>, name: u32) -> i32 {
    let mut integer = [0];
    gl.get_integers(name, &mut integer);
    let [integer] = integer;
    integer
}

/// How much of the GPU's memory a canvas of `size` has whose page wants it as `attributes`
/// say, with so many `samples` a pixel, if there are several. A color has 4 bytes, and so
/// have a depth and a stencil together. There are three pictures while Viz shows one and is
/// given the next as the page draws another.
fn bytes(attributes: &DrawingBufferAttributes, samples: Option<i32>, size: Size) -> u64 {
    const PICTURES: u64 = 3;
    let samples = samples.map(|count| u64::from(count.unsigned_abs()));
    let has_more = attributes.depth || attributes.stencil;
    let behind = if has_more { samples.unwrap_or(1) } else { 0 };
    let colors = PICTURES.saturating_add(samples.unwrap_or(0));
    u64::from(size.width)
        .saturating_mul(u64::from(size.height))
        .saturating_mul(colors.saturating_add(behind))
        .saturating_mul(4)
}

fn fits(bytes: u64, room: u64) -> Result<(), Over> {
    if bytes > room {
        return Err(lost(format!("its canvas has {bytes} bytes, of {room}")));
    }
    Ok(())
}

impl DrawingBuffer {
    pub(super) fn size(&self) -> Size {
        self.size
    }

    /// How much of the GPU's memory it has, in bytes.
    pub(super) fn bytes(&self) -> u64 {
        let samples = self.samples.map(|samples| samples.count);
        bytes(&self.attributes, samples, self.size)
    }

    /// For a canvas of `size`, in a context that is `gl`'s and new, if `room` bytes are
    /// enough for it.
    pub(super) fn new(
        gl: &mut Current<'_>,
        pictures: Pictures,
        attributes: DrawingBufferAttributes,
        limits: Limits,
        size: Size,
        room: u64,
    ) -> Result<Self, Over> {
        let size = limits.drawing_buffer(size);
        gl.enable_drawing_buffers();
        let count = if attributes.antialias {
            integer(gl, gl::GL_MAX_SAMPLES).min(SAMPLES)
        } else {
            0
        };
        let count = (count > 1).then_some(count);
        fits(bytes(&attributes, count, size), room)?;
        let picture = pictures.next(gl, size).map_err(lost)?;
        let samples = count.map(|count| Samples {
            count,
            renderbuffer: gl.create_renderbuffer(),
            resolved: gl.create_framebuffer(),
        });
        let has_more = attributes.depth || attributes.stencil;
        let depth_stencil = has_more.then(|| gl.create_renderbuffer());
        let framebuffer = gl.create_framebuffer();
        gl.bind_framebuffer(gl::GL_FRAMEBUFFER, framebuffer);
        // All of it, as OpenGL begins with what a context is made with.
        gl.viewport(0, 0, side(size.width), side(size.height));
        gl.scissor(0, 0, side(size.width), side(size.height));
        let this = Self {
            attributes,
            limits,
            size,
            pictures,
            picture,
            color_space: PredefinedColorSpace::default(),
            framebuffer,
            draws_to: None,
            reads_from: None,
            samples,
            depth_stencil,
            color_mask: [true; 4],
            has_masks: false,
            has_local_storage: false,
            is_drawn: true,
            is_read: true,
        };
        this.make_room(gl);
        this.draw_to_picture(gl)?;
        this.clear(gl);
        Ok(this)
    }

    /// Whether a pixel has several samples.
    pub(super) fn is_antialiased(&self) -> bool {
        self.samples.is_some()
    }

    /// The page draws to `framebuffer` from now on, or reads it, or both, as `target` says:
    /// none is the canvas. It is an error if that says something else.
    pub(super) fn bind_framebuffer(
        &mut self,
        gl: &mut Current<'_>,
        target: u32,
        framebuffer: Option<u32>,
    ) -> Result<(), u32> {
        match target {
            gl::GL_FRAMEBUFFER => {
                self.draws_to = framebuffer;
                self.reads_from = framebuffer;
            }
            gl::GL_DRAW_FRAMEBUFFER => self.draws_to = framebuffer,
            gl::GL_READ_FRAMEBUFFER => self.reads_from = framebuffer,
            _ => return Err(gl::GL_INVALID_ENUM),
        }
        self.bind_pages(gl);
        self.mask_colors(gl);
        Ok(())
    }

    /// The page's `framebuffer` is no more: where it was bound, the canvas is now, where
    /// OpenGL has what isn't there.
    pub(super) fn framebuffer_deleted(&mut self, gl: &mut Current<'_>, framebuffer: u32) {
        let bound = [&mut self.draws_to, &mut self.reads_from];
        let was_bound = bound.map(|bound| bound.take_if(|bound| *bound == framebuffer).is_some());
        // Binding any ends the pixel local storage of the one that is drawn to.
        if was_bound.contains(&true) {
            self.bind_pages(gl);
            self.mask_colors(gl);
        }
    }

    /// The page may have pixel local storage from now on, by
    /// `GL_ANGLE_shader_pixel_local_storage`.
    pub(super) fn use_local_storage(&mut self) {
        self.has_local_storage = true;
    }

    /// The page's pixel local storage, if it began, rests until [`resume`](Self::resume):
    /// what is done to the canvas between, whose framebuffer is bound for that, would end it
    /// (Blink's `ScopedPixelLocalStorageInterrupt`). The page's framebuffers are bound at both.
    fn interrupt(&self, gl: &mut Current<'_>) {
        if self.has_local_storage {
            gl.framebuffer_pixel_local_storage_interrupt();
        }
    }

    fn resume(&self, gl: &mut Current<'_>) {
        if self.has_local_storage {
            gl.framebuffer_pixel_local_storage_restore();
        }
    }

    /// Whether what is bound to `target` is the canvas, and none of the page's own.
    pub(super) fn is_bound(&self, target: u32) -> bool {
        match target {
            gl::GL_READ_FRAMEBUFFER => self.reads_from.is_none(),
            _ => self.draws_to.is_none(),
        }
    }

    /// Whether what is read is the canvas and has no alpha: that of the picture is no
    /// business of the page's.
    pub(super) fn is_read_without_alpha(&self) -> bool {
        self.reads_from.is_none() && !self.attributes.alpha
    }

    /// Does `read`, which reads the pixels of what is bound for that. Of the canvas they are
    /// the picture's: OpenGL ES doesn't read where a pixel has several samples.
    pub(super) fn read<T>(
        &self,
        gl: &mut Current<'_>,
        read: impl FnOnce(&mut Current<'_>) -> T,
    ) -> T {
        let is_one = self.reads_from.is_none() && self.is_read;
        let Some(samples) = self.samples.filter(|_| is_one) else {
            return read(gl);
        };
        self.resolve(gl, samples);
        gl.bind_framebuffer(gl::GL_READ_FRAMEBUFFER, samples.resolved);
        let result = read(gl);
        self.bind_pages(gl);
        result
    }

    /// The same of the canvas, whatever the page has bound to read and to be read to.
    pub(super) fn read_canvas<T>(
        &self,
        gl: &mut Current<'_>,
        read: impl FnOnce(&mut Current<'_>) -> T,
    ) -> T {
        self.interrupt(gl);
        let target = gl::GL_PIXEL_PACK_BUFFER;
        let buffer = match gl.webgl() {
            WebGl::One => 0,
            WebGl::Two => integer(gl, gl::GL_PIXEL_PACK_BUFFER_BINDING).cast_unsigned(),
        };
        if buffer != 0 {
            gl.bind_buffer(target, 0);
        }
        let result = if let Some(samples) = self.samples {
            self.resolve(gl, samples);
            gl.bind_framebuffer(gl::GL_READ_FRAMEBUFFER, samples.resolved);
            read(gl)
        } else {
            gl.bind_framebuffer(gl::GL_READ_FRAMEBUFFER, self.framebuffer);
            self.with_colors_to_read(gl, read)
        };
        self.bind_pages(gl);
        if buffer != 0 {
            gl.bind_buffer(target, buffer);
        }
        self.resume(gl);
        result
    }

    /// Does `read` while the canvas is bound to be read and has its colors for that, whether
    /// or not the page wants them.
    fn with_colors_to_read<T>(
        &self,
        gl: &mut Current<'_>,
        read: impl FnOnce(&mut Current<'_>) -> T,
    ) -> T {
        if self.is_read {
            return read(gl);
        }
        gl.read_buffer(gl::GL_COLOR_ATTACHMENT0);
        let result = read(gl);
        gl.read_buffer(gl::GL_NONE);
        result
    }

    fn bind_pages(&self, gl: &mut Current<'_>) {
        let draws_to = self.draws_to.unwrap_or(self.framebuffer);
        let reads_from = self.reads_from.unwrap_or(self.framebuffer);
        gl.bind_framebuffer(gl::GL_FRAMEBUFFER, draws_to);
        if reads_from != draws_to {
            gl.bind_framebuffer(gl::GL_READ_FRAMEBUFFER, reads_from);
        }
    }

    /// The canvas is of `size` now, with nothing on it, if `room` bytes are enough for that:
    /// its page can't be told otherwise that they aren't than by its loss. The viewport stays
    /// as the page has it.
    pub(super) fn resize(
        &mut self,
        gl: &mut Current<'_>,
        size: Size,
        room: u64,
    ) -> Result<(), Over> {
        self.size = self.limits.drawing_buffer(size);
        fits(self.bytes(), room)?;
        self.interrupt(gl);
        gl.bind_framebuffer(gl::GL_FRAMEBUFFER, self.framebuffer);
        let next = self.pictures.next(gl, self.size).map_err(lost)?;
        // Nobody has seen it.
        let last = replace(&mut self.picture, next);
        gl.delete_texture(last.texture());
        self.make_room(gl);
        self.draw_to_picture(gl)?;
        self.clear(gl);
        self.bind_pages(gl);
        self.resume(gl);
        Ok(())
    }

    /// The canvas's colors stand for those of `color_space` from now on, and there is nothing
    /// on it, as after a [`resize`](Self::resize).
    pub(super) fn set_color_space(
        &mut self,
        gl: &mut Current<'_>,
        color_space: PredefinedColorSpace,
    ) -> Result<(), Over> {
        self.color_space = color_space;
        // It has as much as before.
        self.resize(gl, self.size, u64::MAX)
    }

    /// What the page drew till now, for Viz to show, and it goes on with another picture.
    /// None if Viz has lost the device that it is on.
    pub(super) fn show(&mut self, gl: &mut Current<'_>) -> Result<Option<SharedImageHandle>, Over> {
        self.hand_over(gl, self.attributes.is_preserved)
    }

    /// The same, and what the page drew stays all the same.
    pub(super) fn copy(&mut self, gl: &mut Current<'_>) -> Result<Option<SharedImageHandle>, Over> {
        self.hand_over(gl, true)
    }

    fn hand_over(
        &mut self,
        gl: &mut Current<'_>,
        stays: bool,
    ) -> Result<Option<SharedImageHandle>, Over> {
        let next = self.pictures.next(gl, self.size).map_err(lost)?;
        self.interrupt(gl);
        gl.bind_framebuffer(gl::GL_FRAMEBUFFER, self.framebuffer);
        if let Some(samples) = self.samples {
            self.resolve(gl, samples);
        } else if stays {
            let (width, height) = (side(self.size.width), side(self.size.height));
            gl.copy_texture(self.picture.texture(), next.texture(), width, height);
        }
        let drawn = replace(&mut self.picture, next);
        let shown = self.pictures.show(gl, drawn, self.color_space);
        self.draw_to_picture(gl)?;
        if !stays {
            self.clear(gl);
        }
        self.bind_pages(gl);
        self.resume(gl);
        Ok(shown)
    }

    /// The page has `mask` of the colors written from now on.
    pub(super) fn set_color_mask(&mut self, gl: &mut Current<'_>, mask: [bool; 4]) {
        if self.has_masks {
            let [red, green, blue, alpha] = mask;
            gl.color_mask(red, green, blue, alpha);
        }
        self.color_mask = mask;
        self.mask_colors(gl);
    }

    /// The same of the `index`th alone that a shader's colors go to.
    pub(super) fn set_indexed_color_mask(
        &mut self,
        gl: &mut Current<'_>,
        index: u32,
        mask: [bool; 4],
    ) {
        if index == 0 {
            self.color_mask = mask;
            self.mask_colors(gl);
        } else {
            let [red, green, blue, alpha] = mask;
            gl.color_mask_indexed(index, red, green, blue, alpha);
        }
    }

    /// The page may have a mask of each from now on, by `GL_OES_draw_buffers_indexed`.
    pub(super) fn use_masks(&mut self) {
        self.has_masks = true;
    }

    /// Which of what the page draws to has a shader's colors from now on. The canvas is one,
    /// `GL_BACK`, and it is an error to say anything else but that or nothing then.
    pub(super) fn set_draw_buffers(
        &mut self,
        gl: &mut Current<'_>,
        buffers: &[u32],
    ) -> Result<(), u32> {
        if self.draws_to.is_some() {
            gl.draw_buffers(buffers);
            return Ok(());
        }
        self.is_drawn = match buffers {
            [gl::GL_BACK] => true,
            [gl::GL_NONE] => false,
            _ => return Err(gl::GL_INVALID_OPERATION),
        };
        gl.draw_buffers(&[of_canvas(self.is_drawn)]);
        Ok(())
    }

    /// Which of what the page reads its colors are read from, as `set_draw_buffers` has it.
    pub(super) fn set_read_buffer(&mut self, gl: &mut Current<'_>, buffer: u32) -> Result<(), u32> {
        if self.reads_from.is_some() {
            gl.read_buffer(buffer);
            return Ok(());
        }
        self.is_read = match buffer {
            gl::GL_BACK => true,
            gl::GL_NONE => false,
            gl::GL_COLOR_ATTACHMENT0..=gl::GL_COLOR_ATTACHMENT31 => {
                return Err(gl::GL_INVALID_OPERATION);
            }
            _ => return Err(gl::GL_INVALID_ENUM),
        };
        gl.read_buffer(of_canvas(self.is_read));
        Ok(())
    }

    /// Copies pixels from what the page reads to what it draws to: those between two corners,
    /// each an x and a y.
    pub(super) fn blit(
        &self,
        gl: &mut Current<'_>,
        [from_x0, from_y0, from_x1, from_y1]: [i32; 4],
        [to_x0, to_y0, to_x1, to_y1]: [i32; 4],
        mask: u32,
        filter: u32,
    ) {
        let copy = |gl: &mut Current<'_>| {
            gl.blit_framebuffer(
                from_x0, from_y0, from_x1, from_y1, to_x0, to_y0, to_x1, to_y1, mask, filter,
            );
        };
        let is_colored =
            mask & gl::GL_COLOR_BUFFER_BIT != 0 && self.draws_to.is_none() && self.is_drawn;
        if !is_colored || self.attributes.alpha {
            return copy(gl);
        }
        if self.samples.is_none() && self.has_samples_to_read(gl) {
            self.copy_without_alpha(gl, copy);
        } else {
            copy(gl);
        }
        // Which colors are written says nothing of what is copied, and these may have an
        // alpha. The scissors do of both.
        let is_discarded = gl.is_enabled(gl::GL_RASTERIZER_DISCARD);
        gl.disable(gl::GL_RASTERIZER_DISCARD);
        self.mask_first(gl, [false, false, false, true]);
        gl.clear_buffer_fv(gl::GL_COLOR, 0, &[0.0, 0.0, 0.0, 1.0]);
        turn(gl, gl::GL_RASTERIZER_DISCARD, is_discarded);
        self.mask_colors(gl);
    }

    /// Whether a pixel of what the page reads has several samples.
    fn has_samples_to_read(&self, gl: &mut Current<'_>) -> bool {
        let Some(reads_from) = self.reads_from else {
            return false;
        };
        // It says so only of what is drawn to.
        gl.bind_framebuffer(gl::GL_DRAW_FRAMEBUFFER, reads_from);
        let samples = integer(gl, gl::GL_SAMPLES);
        gl.bind_framebuffer(gl::GL_DRAW_FRAMEBUFFER, self.framebuffer);
        samples > 0
    }

    /// Does `copy`, from what has several samples a pixel to the canvas, which has one and no
    /// alpha: OpenGL ES copies those only to what is of their format, which is without alpha
    /// too then. The picture is not, so they go to such a one first.
    fn copy_without_alpha(&self, gl: &mut Current<'_>, copy: impl FnOnce(&mut Current<'_>)) {
        let bound = integer(gl, gl::GL_RENDERBUFFER_BINDING).cast_unsigned();
        let [framebuffer, renderbuffer] = [gl.create_framebuffer(), gl.create_renderbuffer()];
        let (width, height) = (side(self.size.width), side(self.size.height));
        let all = |gl: &mut Current<'_>| {
            let (mask, filter) = (gl::GL_COLOR_BUFFER_BIT, gl::GL_NEAREST);
            gl.blit_framebuffer(0, 0, width, height, 0, 0, width, height, mask, filter);
        };
        gl.bind_framebuffer(gl::GL_FRAMEBUFFER, framebuffer);
        let first = gl::GL_COLOR_ATTACHMENT0;
        self.attach(gl, first, gl::GL_RGB8, renderbuffer);
        if let Some(behind) = self.depth_stencil {
            // The page's copy is one, which goes wrong as a whole.
            let (attachment, _) = self.behind();
            let target = gl::GL_RENDERBUFFER;
            gl.framebuffer_renderbuffer(gl::GL_FRAMEBUFFER, attachment, target, behind);
        }
        // What the page's copy doesn't reach stays. The scissors are as the page has them,
        // for all three.
        gl.bind_framebuffer(gl::GL_READ_FRAMEBUFFER, self.framebuffer);
        self.with_colors_to_read(gl, all);
        self.bind_pages(gl);
        gl.bind_framebuffer(gl::GL_DRAW_FRAMEBUFFER, framebuffer);
        copy(gl);
        gl.bind_framebuffer(gl::GL_READ_FRAMEBUFFER, framebuffer);
        gl.bind_framebuffer(gl::GL_DRAW_FRAMEBUFFER, self.framebuffer);
        all(gl);
        self.bind_pages(gl);
        gl.delete_framebuffer(framebuffer);
        gl.bind_renderbuffer(gl::GL_RENDERBUFFER, bound);
        gl.delete_renderbuffer(renderbuffer);
    }

    /// The page needs nothing any more of what is at `attachments` of what is bound to
    /// `target`, or of `area` of that.
    pub(super) fn invalidate(
        &self,
        gl: &mut Current<'_>,
        target: u32,
        attachments: &[u32],
        area: Option<[i32; 4]>,
    ) -> Result<(), u32> {
        if !self.is_bound(target) {
            gl.invalidate_framebuffer(target, attachments, area);
            return Ok(());
        }
        let mut of_canvas = Vec::new();
        for attachment in attachments {
            match *attachment {
                // They are shown yet, and one without an alpha has to keep it.
                gl::GL_COLOR => {}
                gl::GL_DEPTH => of_canvas.push(gl::GL_DEPTH_ATTACHMENT),
                gl::GL_STENCIL => of_canvas.push(gl::GL_STENCIL_ATTACHMENT),
                _ => return Err(gl::GL_INVALID_ENUM),
            }
        }
        gl.invalidate_framebuffer(target, &of_canvas, area);
        Ok(())
    }

    /// What the page is told `name` is, where what it is here is none of its doing.
    pub(super) fn integers(&self, name: u32) -> Option<Vec<i32>> {
        let buffer = |is_one| if is_one { gl::GL_BACK } else { gl::GL_NONE };
        let buffer = |is_one| Some(vec![buffer(is_one).cast_signed()]);
        match name {
            gl::GL_ALPHA_BITS if self.draws_to.is_none() && !self.attributes.alpha => Some(vec![0]),
            gl::GL_COLOR_WRITEMASK => Some(self.color_mask.map(i32::from).to_vec()),
            gl::GL_DRAW_BUFFER0 if self.draws_to.is_none() => buffer(self.is_drawn),
            gl::GL_READ_BUFFER if self.reads_from.is_none() => buffer(self.is_read),
            _ => None,
        }
    }

    /// Gives the renderbuffers room for as many pixels as there are.
    fn make_room(&self, gl: &mut Current<'_>) {
        let bound = integer(gl, gl::GL_RENDERBUFFER_BINDING).cast_unsigned();
        if let Some(Samples { renderbuffer, .. }) = self.samples {
            self.attach(gl, gl::GL_COLOR_ATTACHMENT0, gl::GL_RGBA8, renderbuffer);
        }
        if let Some(renderbuffer) = self.depth_stencil {
            let (attachment, format) = self.behind();
            let format = match gl.webgl() {
                WebGl::One => format,
                // A page copies them only from and to what is of the same format, which it
                // can't ask for: other engines have this one, whichever it wants of them.
                WebGl::Two => gl::GL_DEPTH24_STENCIL8,
            };
            self.attach(gl, attachment, format, renderbuffer);
        }
        gl.bind_renderbuffer(gl::GL_RENDERBUFFER, bound);
    }

    /// Where what is behind the colors is, and of which format, if there is any.
    fn behind(&self) -> (u32, u32) {
        match self.attributes {
            DrawingBufferAttributes { depth: false, .. } => {
                (gl::GL_STENCIL_ATTACHMENT, gl::GL_STENCIL_INDEX8)
            }
            DrawingBufferAttributes { stencil: false, .. } => {
                (gl::GL_DEPTH_ATTACHMENT, gl::GL_DEPTH_COMPONENT24)
            }
            _ => (gl::GL_DEPTH_STENCIL_ATTACHMENT, gl::GL_DEPTH24_STENCIL8),
        }
    }

    /// Room at the attachment of what is bound, for as many pixels and samples as there are.
    fn attach(&self, gl: &mut Current<'_>, attachment: u32, format: u32, renderbuffer: u32) {
        let target = gl::GL_RENDERBUFFER;
        let (width, height) = (side(self.size.width), side(self.size.height));
        let samples = self.samples.map_or(0, |samples| samples.count);
        gl.bind_renderbuffer(target, renderbuffer);
        gl.renderbuffer_storage_multisample(target, samples, format, width, height);
        gl.framebuffer_renderbuffer(gl::GL_FRAMEBUFFER, attachment, target, renderbuffer);
    }

    /// Has what the page draws from now on go to the picture, sooner or later. An error if
    /// it can't draw at all.
    fn draw_to_picture(&self, gl: &mut Current<'_>) -> Result<(), Over> {
        if let Some(Samples { resolved, .. }) = self.samples {
            gl.bind_framebuffer(gl::GL_FRAMEBUFFER, resolved);
        }
        gl.framebuffer_texture_2d(
            gl::GL_FRAMEBUFFER,
            gl::GL_COLOR_ATTACHMENT0,
            gl::GL_TEXTURE_2D,
            self.picture.texture(),
            0,
        );
        is_complete(gl)?;
        if self.samples.is_some() {
            gl.bind_framebuffer(gl::GL_FRAMEBUFFER, self.framebuffer);
            is_complete(gl)?;
        }
        Ok(())
    }

    /// Gives the picture the pixels of what the page drew. What it has bound isn't any more
    /// afterwards.
    fn resolve(&self, gl: &mut Current<'_>, Samples { resolved, .. }: Samples) {
        let has_scissors = gl.is_enabled(gl::GL_SCISSOR_TEST);
        gl.disable(gl::GL_SCISSOR_TEST);
        gl.bind_framebuffer(gl::GL_READ_FRAMEBUFFER, self.framebuffer);
        gl.bind_framebuffer(gl::GL_DRAW_FRAMEBUFFER, resolved);
        let (width, height) = (side(self.size.width), side(self.size.height));
        let (mask, filter) = (gl::GL_COLOR_BUFFER_BIT, gl::GL_NEAREST);
        self.with_colors_to_read(gl, |gl| {
            gl.blit_framebuffer(0, 0, width, height, 0, 0, width, height, mask, filter);
        });
        turn(gl, gl::GL_SCISSOR_TEST, has_scissors);
    }

    /// Has nothing on the canvas, whatever the page has set for how it draws and clears,
    /// which is as it was afterwards.
    ///
    /// A canvas without alpha has one that is always 1, and that nothing writes: there is
    /// no format without that both devices can have.
    fn clear(&self, gl: &mut Current<'_>) {
        let pages = Clearing::of(gl);
        let nothing = Clearing {
            color: [0.0, 0.0, 0.0, if self.attributes.alpha { 0.0 } else { 1.0 }],
            depth: 1.0,
            stencil: 0,
            is_depth_written: true,
            stencil_mask: u32::MAX,
            has_scissors: false,
            is_discarded: false,
        };
        nothing.set(gl);
        self.mask_first(gl, [true; 4]);
        if !self.is_drawn {
            gl.draw_buffers(&[of_canvas(true)]);
        }
        gl.clear(gl::GL_COLOR_BUFFER_BIT | gl::GL_DEPTH_BUFFER_BIT | gl::GL_STENCIL_BUFFER_BIT);
        if !self.is_drawn {
            gl.draw_buffers(&[of_canvas(false)]);
        }
        pages.set(gl);
        self.mask_colors(gl);
    }

    fn mask_colors(&self, gl: &mut Current<'_>) {
        let [red, green, blue, alpha] = self.color_mask;
        // One of the page's own may have an alpha.
        let has_alpha = self.attributes.alpha || self.draws_to.is_some();
        self.mask_first(gl, [red, green, blue, alpha && has_alpha]);
    }

    /// Has `mask` of the colors written of the first that a shader's go to. The page's masks
    /// of the others stay, if it can have some.
    fn mask_first(&self, gl: &mut Current<'_>, [red, green, blue, alpha]: [bool; 4]) {
        if self.has_masks {
            gl.color_mask_indexed(0, red, green, blue, alpha);
        } else {
            gl.color_mask(red, green, blue, alpha);
        }
    }
}

/// What OpenGL has the canvas' colors as, which is a framebuffer to it like the page's own: or
/// that it has none.
fn of_canvas(is_one: bool) -> u32 {
    if is_one {
        gl::GL_COLOR_ATTACHMENT0
    } else {
        gl::GL_NONE
    }
}

/// An error if nothing can be drawn to the framebuffer that is bound.
fn is_complete(gl: &mut Current<'_>) -> Result<(), Over> {
    match gl.check_framebuffer_status(gl::GL_FRAMEBUFFER) {
        gl::GL_FRAMEBUFFER_COMPLETE => Ok(()),
        status => Err(lost(format!("nothing can be drawn: {status:#x}"))),
    }
}

fn side(side: u32) -> i32 {
    i32::try_from(side).unwrap_or(i32::MAX)
}

#[cfg(test)]
pub(super) mod tests {
    use std::sync::Arc;

    use gfx::Color;
    use gl_angle::Display;
    use protocol::webgl::{
        Answer, BufferId, Command, Created, Data, Extension, FramebufferId, Numbers, PixelsOf,
        Plain, ProgramId, Question, ShaderId, TextureId, WebGlVersion, push,
    };

    use super::super::context::Context;
    use super::super::pictures::tests::{SIZE, Viz};
    use super::super::tests::with_angle;
    use super::*;
    use crate::wgpu_renderer::{GpuSharedImages, drawing_tests};

    pub(in crate::webgl) const CLEAR: Command<'_> = Command::Clear {
        mask: gl::GL_COLOR_BUFFER_BIT,
    };

    pub(in crate::webgl) fn clear_color([red, green, blue, alpha]: [f32; 4]) -> Command<'static> {
        Command::Plain(Plain::ClearColor {
            red,
            green,
            blue,
            alpha,
        })
    }

    pub(in crate::webgl) fn resize(Size { width, height }: Size) -> Command<'static> {
        Command::Resize { width, height }
    }

    pub(in crate::webgl) fn new(
        display: &mut Display,
        images: &Arc<GpuSharedImages>,
        version: WebGlVersion,
        size: Size,
        buffer: DrawingBufferAttributes,
    ) -> (Context, Created) {
        let made = Context::new(display, Arc::clone(images), version, size, buffer, u64::MAX);
        made.map_err(|over| format!("{over:?}")).unwrap()
    }

    pub(in crate::webgl) fn run(
        display: &mut Display,
        context: &mut Context,
        commands: &[Command<'_>],
    ) {
        let mut batch = Vec::new();
        for command in commands {
            push(&mut batch, command).unwrap();
        }
        context.run(display, &batch).unwrap();
    }

    pub(in crate::webgl) fn error(display: &mut Display, context: &mut Context) -> u32 {
        match context.answer(display, Question::Error) {
            Ok(Answer::Error(error)) => error,
            other => panic!("{other:?}"),
        }
    }

    pub(in crate::webgl) fn integers(
        display: &mut Display,
        context: &mut Context,
        name: u32,
    ) -> Vec<i32> {
        match context.answer(display, Question::Integers(Numbers::OfContext { name })) {
            Ok(Answer::Integers(integers)) => integers.to_vec(),
            other => panic!("{other:?}"),
        }
    }

    /// What a canvas of `size` shows whose context does each of `frames`.
    fn shown(
        viz: &Viz,
        version: WebGlVersion,
        buffer: DrawingBufferAttributes,
        size: Size,
        frames: Vec<Vec<Command<'static>>>,
    ) -> Vec<SharedImageHandle> {
        let images = Arc::clone(&viz.images);
        with_angle(move |display| {
            let (mut context, _) = new(display, &images, version, size, buffer);
            let shown = frames.into_iter().enumerate().map(|(frame, commands)| {
                run(display, &mut context, &commands);
                let shown = context.show(display).unwrap().unwrap();
                let error = error(display, &mut context);
                assert_eq!(error, gl::GL_NO_ERROR, "{version:?} {buffer:?} {frame}");
                shown
            });
            shown.collect()
        })
    }

    /// The first pixel of what is read.
    pub(in crate::webgl) fn pixels(display: &mut Display, context: &mut Context) -> [u8; 4] {
        let which = PixelsOf {
            x: 0,
            y: 0,
            width: 1,
            height: 1,
            format: gl::GL_RGBA,
            kind: gl::GL_UNSIGNED_BYTE,
            bytes: 4,
        };
        match context.answer(display, Question::Pixels(which)) {
            Ok(Answer::Pixels(pixels)) => pixels.bytes.to_vec().try_into().unwrap(),
            other => panic!("{other:?}"),
        }
    }

    /// The color that all of `image` has over `background`.
    pub(in crate::webgl) fn color(
        viz: &mut Viz,
        image: &SharedImageHandle,
        background: Color,
    ) -> [u8; 4] {
        let pixels = viz.pixels_over(image, background);
        assert!(pixels.iter().all(|pixel| *pixel == pixels[0]));
        pixels[0]
    }

    fn is_near(one: [u8; 4], other: [u8; 4]) -> bool {
        one.iter()
            .zip(other)
            .all(|(one, other)| one.abs_diff(other) <= 1)
    }

    /// With every way that a page may have what it draws on.
    #[test]
    fn a_picture_shows_as_the_page_drew_it_and_the_next_begins_with_nothing_or_that() {
        let _gpu = drawing_tests::gpu();
        let mut viz = Viz::new();
        let background = Color::rgb(0, 0, 200);
        let red = [0.5, 0.0, 0.0, 0.5];
        for bits in 0..16 {
            let buffer = DrawingBufferAttributes {
                alpha: bits & 1 != 0,
                depth: false,
                stencil: false,
                antialias: bits & 8 != 0,
                premultiplied_alpha: bits & 2 != 0,
                is_preserved: bits & 4 != 0,
            };
            let first = match (buffer.alpha, buffer.premultiplied_alpha) {
                (true, true) => [128, 0, 100, 255],
                (true, false) => [64, 0, 100, 255],
                (false, _) => [128, 0, 0, 255],
            };
            let nothing = if buffer.alpha {
                [0, 0, 200, 255]
            } else {
                [0, 0, 0, 255]
            };
            let second = if buffer.is_preserved { first } else { nothing };
            for version in [WebGlVersion::One, WebGlVersion::Two] {
                // What the page clears with is as it was, though the picture was cleared.
                let frames = vec![
                    vec![],
                    vec![clear_color(red), CLEAR],
                    vec![],
                    vec![CLEAR],
                    vec![CLEAR, resize(Size::new(20, 10))],
                    vec![CLEAR],
                ];
                let wanted = [nothing, first, second, first, nothing, first];
                let shown = shown(&viz, version, buffer, SIZE, frames);
                for (frame, (image, wanted)) in shown.iter().zip(wanted).enumerate() {
                    let seen = color(&mut viz, image, background);
                    assert!(
                        is_near(seen, wanted),
                        "{version:?} {buffer:?} {frame}: {seen:?} isn't {wanted:?}"
                    );
                }
            }
        }
    }

    /// Others are drawn with what is on a canvas while the page draws on: that stays, whether
    /// what is shown would or not, and with its edges smooth.
    #[test]
    fn what_is_copied_stays() {
        let _gpu = drawing_tests::gpu();
        let mut viz = Viz::new();
        let background = Color::rgb(0, 0, 200);
        let images = Arc::clone(&viz.images);
        for bits in 0..16 {
            let buffer = DrawingBufferAttributes {
                alpha: bits & 1 != 0,
                depth: false,
                stencil: false,
                antialias: bits & 2 != 0,
                premultiplied_alpha: bits & 4 != 0,
                is_preserved: bits & 8 != 0,
            };
            let images = Arc::clone(&images);
            let (copies, shown, errors) = with_angle(move |display| {
                let version = WebGlVersion::Two;
                let (mut context, _) = new(display, &images, version, SIZE, buffer);
                let context = &mut context;
                let red = [0.5, 0.0, 0.0, 0.5];
                let none = context.copy(display).unwrap().unwrap();
                run(display, context, &[clear_color(red), CLEAR]);
                let [first, second] = [(); 2].map(|()| context.copy(display).unwrap().unwrap());
                // A part is drawn on top of it.
                let green = [0.0, 1.0, 0.0, 1.0];
                let part = Plain::Scissor {
                    x: 0,
                    y: 0,
                    width: 9,
                    height: 9,
                };
                let capability = gl::GL_SCISSOR_TEST;
                let draws = [
                    Command::Plain(Plain::Enable { capability }),
                    Command::Plain(part),
                    clear_color(green),
                    CLEAR,
                ];
                run(display, context, &draws);
                let third = context.copy(display).unwrap().unwrap();
                let shown = [(); 2].map(|()| context.show(display).unwrap().unwrap());
                ([none, first, second, third], shown, error(display, context))
            });
            assert_eq!(errors, gl::GL_NO_ERROR, "{buffer:?}");
            let [none, first, second, third] =
                copies.map(|image| viz.pixels_over(&image, background));
            let [shown, next] = shown.map(|image| viz.pixels_over(&image, background));
            let of = |color: [u8; 4]| vec![color; first.len()];
            let is = |is: &[[u8; 4]], wanted: [u8; 4]| {
                assert!(is.iter().all(|one| is_near(*one, wanted)), "{buffer:?}");
            };
            if buffer.alpha {
                is(&none, [0, 0, 200, 255]);
            } else {
                is(&none, [0, 0, 0, 255]);
            }
            let red = match (buffer.alpha, buffer.premultiplied_alpha) {
                (true, true) => [128, 0, 100, 255],
                (true, false) => [64, 0, 100, 255],
                (false, _) => [128, 0, 0, 255],
            };
            is(&first, red);
            assert!(second == first && shown == third, "{buffer:?}");
            let greens = third.iter().filter(|color| **color == [0, 255, 0, 255]);
            assert_eq!(greens.count(), 81, "{buffer:?}");
            assert!(next == if buffer.is_preserved { third } else { none });
            assert_ne!(first, of([0, 255, 0, 255]));
        }
    }

    /// They are shown as the screen has them, which is of sRGB, and read as they are.
    #[test]
    fn a_canvass_colors_are_of_its_color_space() {
        use PredefinedColorSpace::{DisplayP3, Srgb};
        let _gpu = drawing_tests::gpu();
        with_angle(|display| {
            let mut viz = Viz::new();
            let half = [204.0, 77.0, 51.0, 102.0].map(|byte: f32| byte / 255.0);
            let [red, green, blue, alpha] = half;
            for bits in 0..16 {
                let buffer = DrawingBufferAttributes {
                    alpha: bits & 1 != 0,
                    premultiplied_alpha: bits & 2 != 0,
                    antialias: bits & 4 != 0,
                    is_preserved: bits & 8 != 0,
                    ..Default::default()
                };
                let version = WebGlVersion::Two;
                let (mut context, _) = new(display, &viz.images, version, SIZE, buffer);
                let context = &mut context;
                let is_multiplied = buffer.alpha && buffer.premultiplied_alpha;
                let color = if is_multiplied {
                    [red * alpha, green * alpha, blue * alpha, alpha]
                } else {
                    half
                };
                let drawn = [clear_color(color), CLEAR];
                let mut shows = |display: &mut Display, context: &mut Context, blue| {
                    let image = context.show(display).unwrap().unwrap();
                    super::tests::color(&mut viz, &image, Color::rgb(0, 0, blue))
                };
                // Over black it is as much darker as it has less alpha.
                let seen = |color: [u8; 3]| {
                    let times = if buffer.alpha { alpha } else { 1.0 };
                    let [red, green, blue] = color.map(|byte| (f32::from(byte) * times) as u8);
                    [red, green, blue, 255]
                };
                let is = |is: [u8; 4], wanted: [u8; 4]| {
                    let mut both = is.iter().zip(wanted);
                    let is_near = both.all(|(is, wanted)| is.abs_diff(wanted) <= 2);
                    assert!(is_near, "{buffer:?}: {is:?}, not {wanted:?}");
                };
                run(display, context, &drawn);
                is(shows(display, context, 0), seen([204, 77, 51]));

                // There is nothing on it once they are of another, nor what the page had.
                run(display, context, &drawn);
                run(
                    display,
                    context,
                    &[Command::DrawingBufferColorSpace(DisplayP3)],
                );
                let nothing = pixels(display, context);
                assert_eq!(nothing[..3], [0; 3], "{buffer:?}");
                is(shows(display, context, 0), [0, 0, 0, 255]);

                // Of each picture that it has since: some of them were shown before.
                for _ in 0..4 {
                    run(display, context, &drawn);
                    let read = pixels(display, context);
                    let wanted = color.map(|part| (part * 255.0) as u8);
                    is(
                        [read[0], read[1], read[2], 0],
                        [wanted[0], wanted[1], wanted[2], 0],
                    );
                    is(shows(display, context, 0), seen([221, 64, 37]));
                }
                // What has more of a color than of its alpha is added to what is under it.
                if is_multiplied {
                    for (alpha, blue) in [(0.0, 200), (0.25, 150)] {
                        let red = clear_color([0.5, 0.0, 0.0, alpha]);
                        run(display, context, &[red, CLEAR]);
                        is(shows(display, context, 200), [139, 0, blue, 255]);
                    }
                }
                // A larger one is as well.
                run(display, context, &[resize(Size::new(9, 9)), resize(SIZE)]);
                run(display, context, &drawn);
                is(shows(display, context, 0), seen([221, 64, 37]));

                run(display, context, &[Command::DrawingBufferColorSpace(Srgb)]);
                for _ in 0..4 {
                    run(display, context, &drawn);
                    is(shows(display, context, 0), seen([204, 77, 51]));
                }
                assert_eq!(error(display, context), gl::GL_NO_ERROR);
            }
        });
    }

    /// Of the pictures that it had, only the one that it draws on is in the context: a
    /// texture's number is given again once it is deleted. One that the GPU is to read yet
    /// is there too, so each time it is waited for.
    #[test]
    fn a_context_keeps_no_picture_that_it_drew() {
        let _gpu = drawing_tests::gpu();
        let viz = Viz::new();
        let images = Arc::clone(&viz.images);
        let most = with_angle(move |display| {
            let gpu = images.gpu().unwrap();
            let pictures = Pictures::new(display, images, true);
            let mut context = display.create_context(gl_angle::WebGl::Two).unwrap();
            let mut gl = display.make_current(&mut context).unwrap();
            let limits = Limits {
                max_texture_size: 2048,
                max_renderbuffer_size: 2048,
                max_viewport_dims: [2048; 2],
                ..Limits::LEAST
            };
            let attributes = DrawingBufferAttributes::default();
            let made = DrawingBuffer::new(&mut gl, pictures, attributes, limits, SIZE, u64::MAX);
            let mut buffer = made.map_err(|over| format!("{over:?}")).unwrap();
            let sizes = (1..=20).map(|side| Size::new(side, side));
            let numbers = sizes.map(|size| {
                buffer.resize(&mut gl, size, u64::MAX).unwrap();
                let resized = buffer.picture.texture();
                buffer.show(&mut gl).unwrap().unwrap();
                gpu.finish();
                resized.max(buffer.picture.texture())
            });
            numbers.max().unwrap()
        });
        assert!(most < 10, "{most}");
    }

    /// A page draws with its lowest row first, and all of it there is by where it set its
    /// viewport, whatever size the canvas has since.
    #[test]
    fn what_is_drawn_lands_where_the_page_has_it() {
        let _gpu = drawing_tests::gpu();
        let mut viz = Viz::new();
        let mut begin = triangles(&[[-1., -1., 0., 0.], [3., -1., 0., 0.], [-1., 3., 0., 0.]]);
        let draw = triangle(0);
        begin.push(draw);
        // It begins with all of the canvas that it was made with.
        let small = Size::new(20, 10);
        for antialias in [false, true] {
            let buffer = DrawingBufferAttributes {
                antialias,
                ..Default::default()
            };
            let frames = vec![begin.clone(), vec![resize(SIZE), draw], vec![draw]];
            let shown = shown(&viz, WebGlVersion::One, buffer, small, frames);
            assert_eq!(color(&mut viz, &shown[0], Color::WHITE), BLUE);
            for image in &shown[1..] {
                for (index, pixel) in viz.pixels_over(image, Color::WHITE).iter().enumerate() {
                    let index = u32::try_from(index).unwrap();
                    let (x, y) = (index % SIZE.width, index / SIZE.width);
                    let is_drawn = x < small.width && y >= SIZE.height - small.height;
                    let wanted = if is_drawn { BLUE } else { [255; 4] };
                    assert_eq!(*pixel, wanted, "{x}, {y}");
                }
            }
        }
    }

    const RED: [u8; 4] = [255, 0, 0, 255];
    const BLUE: [u8; 4] = [0, 0, 255, 255];

    /// Has triangles with these corners, each with its x, y, z and how red it is rather than
    /// blue.
    pub(in crate::webgl) fn triangles(corners: &[[f32; 4]]) -> Vec<Command<'static>> {
        let (program, vertex, fragment) = (ProgramId(1), ShaderId(1), ShaderId(2));
        let at = "attribute vec4 at; varying lowp float red;
            void main() { gl_Position = vec4(at.xyz, 1.0); red = at.w; }";
        let color = "varying lowp float red;
            void main() { gl_FragColor = vec4(red, 0.0, 1.0 - red, 1.0); }";
        let mut begin = vec![Command::CreateProgram { program }];
        for (shader, kind, source) in [
            (vertex, gl::GL_VERTEX_SHADER, at),
            (fragment, gl::GL_FRAGMENT_SHADER, color),
        ] {
            begin.extend([
                Command::CreateShader { shader, kind },
                Command::ShaderSource { shader, source },
                Command::CompileShader { shader },
                Command::AttachShader { program, shader },
            ]);
        }
        let corners: Vec<u8> = corners
            .as_flattened()
            .iter()
            .flat_map(|number| number.to_ne_bytes())
            .collect();
        let (target, buffer) = (gl::GL_ARRAY_BUFFER, BufferId(1));
        begin.extend([
            Command::LinkProgram { program },
            Command::UseProgram {
                program: Some(program),
            },
            Command::CreateBuffer { buffer },
            Command::BindBuffer {
                target,
                buffer: Some(buffer),
            },
            Command::BufferDataFrom {
                target,
                data: Data(corners.leak()),
                usage: gl::GL_STATIC_DRAW,
            },
            Command::VertexAttribPointer {
                index: 0,
                size: 4,
                kind: gl::GL_FLOAT,
                normalized: false,
                stride: 0,
                offset: 0,
            },
            Command::Plain(Plain::EnableVertexAttribArray { index: 0 }),
        ]);
        begin
    }

    /// Draws the one with this number.
    pub(in crate::webgl) fn triangle(number: i32) -> Command<'static> {
        Command::DrawArrays {
            mode: gl::GL_TRIANGLES,
            first: 3 * number,
            count: 3,
        }
    }

    const SAMPLES: u32 = 0x80A9;

    /// A slanting edge has pixels that are partly covered: of a color between, where they
    /// have several samples.
    #[test]
    fn edges_are_smooth_where_the_page_wants_them() {
        let _gpu = drawing_tests::gpu();
        with_angle(|display| {
            let mut viz = Viz::new();
            for (antialias, preserve) in [(false, false), (true, false), (true, true)] {
                let buffer = DrawingBufferAttributes {
                    antialias,
                    is_preserved: preserve,
                    ..Default::default()
                };
                for version in [WebGlVersion::One, WebGlVersion::Two] {
                    let (mut context, created) = new(display, &viz.images, version, SIZE, buffer);
                    assert_eq!(created.is_antialiased, antialias);
                    let samples = integers(display, &mut context, SAMPLES);
                    assert_eq!(samples, [if antialias { 4 } else { 0 }]);
                    let half = [[-1., -1., 0., 0.], [1., -1., 0., 0.], [-1., 1., 0., 0.]];
                    let mut begin = triangles(&half);
                    begin.push(triangle(0));
                    run(display, &mut context, &begin);
                    let image = context.show(display).unwrap().unwrap();
                    let pixels = viz.pixels_over(&image, Color::WHITE);
                    let edge = |pixel: &&[u8; 4]| ![BLUE, [255; 4]].contains(*pixel);
                    let edges = pixels.iter().filter(edge).count();
                    assert_eq!(edges >= 37, antialias, "{edges}");
                    assert!(pixels[36 * 61] == BLUE && pixels[60] == [255; 4]);
                    // A frame that nothing is drawn in has the same or nothing.
                    let image = context.show(display).unwrap().unwrap();
                    let next = viz.pixels_over(&image, Color::WHITE);
                    let nothing = vec![[255; 4]; pixels.len()];
                    assert!(next == if preserve { pixels } else { nothing });
                    assert_eq!(error(display, &mut context), gl::GL_NO_ERROR);
                }
            }
        });
    }

    const DEPTH_TEST: u32 = 0x0B71;
    const STENCIL_TEST: u32 = 0x0B90;

    /// A canvas has a depth and a stencil where the page wants them, and what is in them
    /// goes with the picture, or stays with it.
    #[test]
    fn a_canvas_has_the_depth_and_the_stencil_that_were_asked_for() {
        let _gpu = drawing_tests::gpu();
        with_angle(|display| {
            let mut viz = Viz::new();
            // All of the canvas in red, and in blue behind it.
            let all = |z, red| [[-1., -1., z, red], [3., -1., z, red], [-1., 3., z, red]];
            let mut begin = triangles(&[all(-0.5, 1.), all(0.5, 0.)].concat());
            let on = |capability| Command::Plain(Plain::Enable { capability });
            let off = |capability| Command::Plain(Plain::Disable { capability });
            // What the page has written of them has no part in it.
            let written = |is_written| {
                let mask = if is_written { u32::MAX } else { 0 };
                [
                    Command::Plain(Plain::DepthMask { is_written }),
                    Command::Plain(Plain::StencilMask { mask }),
                ]
            };
            begin.extend([
                // Where nothing is drawn yet, by the stencil.
                Command::Plain(Plain::StencilFunc {
                    function: 0x0202,
                    reference: 0,
                    mask: u32::MAX,
                }),
                Command::Plain(Plain::StencilOp {
                    fail: 0x1E00,
                    depth_fail: 0x1E00,
                    depth_pass: 0x1E02,
                }),
            ]);
            for bits in 0..32 {
                let buffer = DrawingBufferAttributes {
                    depth: bits & 1 != 0,
                    stencil: bits & 2 != 0,
                    antialias: bits & 4 != 0,
                    is_preserved: bits & 8 != 0,
                    ..Default::default()
                };
                let version = if bits & 16 != 0 {
                    WebGlVersion::Two
                } else {
                    WebGlVersion::One
                };
                let (mut context, _) = new(display, &viz.images, version, SIZE, buffer);
                let context = &mut context;
                let mut has = |name| integers(display, context, name);
                // `DEPTH_BITS` and `STENCIL_BITS`.
                assert_eq!(has(0x0D56), [if buffer.depth { 24 } else { 0 }]);
                assert_eq!(has(0x0D57), [if buffer.stencil { 8 } else { 0 }]);
                run(display, context, &begin);
                for (test, is_there) in [(DEPTH_TEST, buffer.depth), (STENCIL_TEST, buffer.stencil)]
                {
                    // Each begins with nothing drawn.
                    run(
                        display,
                        context,
                        &[resize(Size::new(9, 9)), resize(SIZE), on(test)],
                    );
                    run(display, context, &[triangle(0), triangle(1)]);
                    run(display, context, &written(false));
                    let image = context.show(display).unwrap().unwrap();
                    run(display, context, &written(true));
                    let wanted = if is_there { RED } else { BLUE };
                    let seen = color(&mut viz, &image, Color::WHITE);
                    assert_eq!(seen, wanted, "{version:?} {buffer:?} {test:#x}");
                    run(display, context, &[triangle(1), off(test)]);
                    let image = context.show(display).unwrap().unwrap();
                    let is_behind = is_there && buffer.is_preserved;
                    let wanted = if is_behind { RED } else { BLUE };
                    let seen = color(&mut viz, &image, Color::WHITE);
                    assert_eq!(seen, wanted, "{version:?} {buffer:?} {test:#x}, then");
                }
                assert_eq!(error(display, context), gl::GL_NO_ERROR);
            }
        });
    }

    /// Nor has what is done for the canvas any part in how the page draws after it.
    #[test]
    fn how_a_page_draws_has_no_part_in_what_is_done_for_its_canvas() {
        let _gpu = drawing_tests::gpu();
        with_angle(|display| {
            let mut viz = Viz::new();
            let sets = [
                clear_color([1.0, 0.0, 0.0, 0.0]),
                Command::Plain(Plain::ClearDepth { depth: 0.25 }),
                Command::Plain(Plain::ClearStencil { stencil: 3 }),
                CLEAR,
                Command::ColorMask([false, true, false, true]),
                Command::Plain(Plain::DepthMask { is_written: false }),
                // `FRONT` and `BACK`.
                Command::Plain(Plain::StencilMaskSeparate {
                    face: 0x0404,
                    mask: 0x8000_0001,
                }),
                Command::Plain(Plain::StencilMaskSeparate {
                    face: 0x0405,
                    mask: 2,
                }),
                Command::Plain(Plain::Scissor {
                    x: 1,
                    y: 2,
                    width: 3,
                    height: 4,
                }),
                Command::Plain(Plain::Enable {
                    capability: gl::GL_SCISSOR_TEST,
                }),
            ];
            let kept: [(u32, &[i32]); 8] = [
                (gl::GL_COLOR_WRITEMASK, &[0, 1, 0, 1]),
                (gl::GL_DEPTH_WRITEMASK, &[0]),
                (gl::GL_STENCIL_CLEAR_VALUE, &[3]),
                (gl::GL_STENCIL_WRITEMASK, &[0x8000_0001_u32.cast_signed()]),
                // `STENCIL_BACK_WRITEMASK`, `SCISSOR_BOX` and `VIEWPORT`.
                (0x8CA5, &[2]),
                (0x0C10, &[1, 2, 3, 4]),
                (0x0BA2, &[0, 0, 61, 37]),
                (gl::GL_RENDERBUFFER_BINDING, &[0]),
            ];
            for bits in 0..16 {
                let buffer = DrawingBufferAttributes {
                    alpha: bits & 1 != 0,
                    stencil: true,
                    antialias: bits & 2 != 0,
                    is_preserved: bits & 4 != 0,
                    ..Default::default()
                };
                let version = if bits & 8 != 0 {
                    WebGlVersion::Two
                } else {
                    WebGlVersion::One
                };
                let (mut context, _) = new(display, &viz.images, version, SIZE, buffer);
                let context = &mut context;
                assert_eq!(integers(display, context, 0x0C10), [0, 0, 61, 37]);
                run(display, context, &sets);
                let mut on = vec![gl::GL_SCISSOR_TEST];
                if version == WebGlVersion::Two {
                    let capability = gl::GL_RASTERIZER_DISCARD;
                    run(
                        display,
                        context,
                        &[Command::Plain(Plain::Enable { capability })],
                    );
                    on.push(capability);
                }
                let nothing = if buffer.alpha {
                    [255; 4]
                } else {
                    [0, 0, 0, 255]
                };
                // What it cleared with has no alpha, nor has the canvas, or what is over
                // white is.
                let red = if buffer.alpha { [255; 4] } else { RED };
                let after = if buffer.is_preserved { red } else { nothing };
                for (frame, wanted) in [red, after, after].into_iter().enumerate() {
                    let image = context.show(display).unwrap().unwrap();
                    let seen = color(&mut viz, &image, Color::WHITE);
                    assert_eq!(seen, wanted, "{buffer:?} {frame}");
                    for (name, wanted) in kept {
                        assert_eq!(integers(display, context, name), wanted, "{name:#x}");
                    }
                    for capability in &on {
                        let is_on = context.answer(display, Question::IsEnabled(*capability));
                        assert_eq!(is_on, Ok(Answer::IsEnabled(true)), "{capability:#x}");
                    }
                    let mut floats = |name| match context
                        .answer(display, Question::Floats(Numbers::OfContext { name }))
                    {
                        Ok(Answer::Floats(floats)) => floats.to_vec(),
                        other => panic!("{other:?}"),
                    };
                    assert_eq!(floats(gl::GL_COLOR_CLEAR_VALUE), [1.0, 0.0, 0.0, 0.0]);
                    assert_eq!(floats(gl::GL_DEPTH_CLEAR_VALUE), [0.25]);
                }
                // All of another size is clear as well.
                run(display, context, &[resize(Size::new(9, 9)), resize(SIZE)]);
                let image = context.show(display).unwrap().unwrap();
                assert_eq!(color(&mut viz, &image, Color::WHITE), nothing);
                let alpha = integers(display, context, gl::GL_ALPHA_BITS);
                assert_eq!(alpha, [if buffer.alpha { 8 } else { 0 }]);
                assert_eq!(error(display, context), gl::GL_NO_ERROR);
            }
        });
    }

    /// By `GL_OES_draw_buffers_indexed`: the canvas has the first's, whichever framebuffer it
    /// was set for, and the others' stay as they are.
    #[test]
    fn each_that_colors_go_to_has_a_mask_of_its_own() {
        const FIRST: u32 = gl::GL_COLOR_ATTACHMENT0;
        let _gpu = drawing_tests::gpu();
        with_angle(|display| {
            let mut viz = Viz::new();
            for (alpha, antialias) in [(true, false), (false, false), (false, true)] {
                let buffer = DrawingBufferAttributes {
                    alpha,
                    antialias,
                    ..Default::default()
                };
                let version = WebGlVersion::Two;
                let (mut context, created) = new(display, &viz.images, version, SIZE, buffer);
                let context = &mut context;
                let extension = Extension::OesDrawBuffersIndexed;
                if !created.extensions.has(extension) {
                    println!("not here");
                    return;
                }
                let framebuffer = FramebufferId(4);
                let bind = |framebuffer| Command::BindFramebuffer {
                    target: gl::GL_FRAMEBUFFER,
                    framebuffer,
                };
                let texture = |number: u32| {
                    let texture = TextureId(number);
                    [
                        Command::CreateTexture { texture },
                        Command::BindTexture {
                            target: gl::GL_TEXTURE_2D,
                            texture: Some(texture),
                        },
                        Command::Plain(Plain::TexStorage2D {
                            target: gl::GL_TEXTURE_2D,
                            levels: 1,
                            internal_format: gl::GL_RGBA8,
                            width: 2,
                            height: 2,
                        }),
                        Command::FramebufferTexture2D {
                            target: gl::GL_FRAMEBUFFER,
                            attachment: FIRST + number,
                            texture_target: gl::GL_TEXTURE_2D,
                            texture: Some(texture),
                            level: 0,
                        },
                    ]
                };
                let begin = [
                    Command::EnableExtension(extension),
                    Command::ColorMask([true, true, false, true]),
                    Command::CreateFramebuffer { framebuffer },
                    bind(Some(framebuffer)),
                ];
                run(display, context, &begin);
                run(display, context, &texture(0));
                run(display, context, &texture(1));
                let of = |index: u32, mask| Command::IndexedColorMask { index, mask };
                let masks = |display: &mut Display, context: &mut Context| {
                    let name = gl::GL_COLOR_WRITEMASK;
                    let all = integers(display, context, name);
                    let each = [0, 1, 2].map(|index| {
                        let which = Numbers::OfIndexed { name, index };
                        match context.answer(display, Question::Integers(which)) {
                            Ok(Answer::Integers(integers)) => integers.to_vec(),
                            other => panic!("{other:?}"),
                        }
                    });
                    assert_eq!(all, each[0]);
                    each
                };
                let third = [1, 1, 0, 1];
                assert_eq!(masks(display, context), [third; 3]);
                let sets = [
                    of(0, [true, false, false, false]),
                    of(1, [false, true, false, true]),
                ];
                run(display, context, &sets);
                let wanted = [[1, 0, 0, 0], [0, 1, 0, 1], third];
                assert_eq!(masks(display, context), wanted);

                // As they are written, and as they stay.
                let to = [FIRST, FIRST + 1].map(u32::to_ne_bytes).concat();
                let draw = [
                    Command::DrawBuffers { buffers: Data(&to) },
                    clear_color([1.0; 4]),
                    CLEAR,
                ];
                run(display, context, &draw);
                let pixel = |display: &mut Display, context: &mut Context, buffer| {
                    run(display, context, &[Command::ReadBuffer { buffer }]);
                    pixels(display, context)
                };
                assert_eq!(pixel(display, context, FIRST), [255, 0, 0, 0]);
                assert_eq!(pixel(display, context, FIRST + 1), [0, 255, 0, 255]);

                // The canvas has one that is 1 always, if a page wanted none.
                run(display, context, &[bind(None), CLEAR]);
                let its = if alpha { 0 } else { 255 };
                assert_eq!(pixels(display, context), [255, 0, 0, its]);
                run(display, context, &[of(0, [true, false, false, true])]);
                run(display, context, &[clear_color([0.0; 4]), CLEAR]);
                assert_eq!(pixels(display, context), [0, 0, 0, its]);
                let wanted = [[1, 0, 0, 1], [0, 1, 0, 1], third];
                for size in [SIZE, Size::new(9, 9)] {
                    let shown = context.show(display).unwrap().unwrap();
                    let seen = color(&mut viz, &shown, Color::WHITE);
                    assert_eq!(seen, if alpha { [255; 4] } else { [0, 0, 0, 255] });
                    run(display, context, &[resize(size)]);
                    assert_eq!(masks(display, context), wanted, "{size:?}");
                }
                if !antialias {
                    // What is copied has the alpha that the canvas has, and they stay too.
                    let from_first = [
                        Command::BindFramebuffer {
                            target: gl::GL_READ_FRAMEBUFFER,
                            framebuffer: Some(framebuffer),
                        },
                        Command::ReadBuffer { buffer: FIRST },
                        Command::BlitFramebuffer {
                            from: [0, 0, 2, 2],
                            to: [0, 0, 2, 2],
                            mask: gl::GL_COLOR_BUFFER_BIT,
                            filter: gl::GL_NEAREST,
                        },
                        bind(None),
                    ];
                    run(display, context, &from_first);
                    assert_eq!(pixels(display, context), [255, 0, 0, its]);
                    assert_eq!(masks(display, context), wanted);
                }
                // All alike again.
                run(
                    display,
                    context,
                    &[Command::ColorMask([true, true, false, true])],
                );
                assert_eq!(masks(display, context), [third; 3]);
                run(display, context, &[bind(Some(framebuffer)), CLEAR]);
                assert_eq!(pixel(display, context, FIRST), [0; 4]);
                assert_eq!(pixel(display, context, FIRST + 1), [0; 4]);
                assert_eq!(error(display, context), gl::GL_NO_ERROR);
            }
        });
    }

    /// A canvas may be of any size: it has a picture of one that there can be.
    #[test]
    fn a_canvas_of_any_size_has_a_picture() {
        let _gpu = drawing_tests::gpu();
        let mut viz = Viz::new();
        let buffer = DrawingBufferAttributes {
            alpha: false,
            ..Default::default()
        };
        for size in [Size::new(0, 0), Size::new(0, 5), Size::new(u32::MAX, 3)] {
            let frames = vec![vec![], vec![resize(SIZE)], vec![resize(size)]];
            for image in shown(&viz, WebGlVersion::One, buffer, size, frames) {
                assert_eq!(color(&mut viz, &image, Color::WHITE), [0, 0, 0, 255]);
            }
        }
    }

    /// The device that a picture is on may be lost: then it isn't shown, and those after it
    /// are on the next.
    #[test]
    fn it_goes_on_after_vizs_device_is_lost() {
        let _gpu = drawing_tests::gpu();
        let mut viz = Viz::new();
        let images = Arc::clone(&viz.images);
        with_angle(move |display| {
            let buffer = DrawingBufferAttributes {
                is_preserved: true,
                ..Default::default()
            };
            let (mut context, _) = new(display, &images, WebGlVersion::One, SIZE, buffer);
            let red = clear_color([1.0, 0.0, 0.0, 1.0]);
            run(display, &mut context, &[red, CLEAR]);
            let before = context.show(display).unwrap().unwrap();
            viz.lose_device(&before);
            assert!(context.show(display).unwrap().is_none());
            let after = context.show(display).unwrap().unwrap();
            assert_eq!(color(&mut viz, &after, Color::WHITE), [255, 0, 0, 255]);
        });
    }
}
