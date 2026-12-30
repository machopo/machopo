//! What a playback is drawn on: `vello_cpu`'s context, which fills pixels
//! here, or `vello_gpu`'s scene, whose shapes are worked out here and
//! filled by the GPU process (Skia's `SkCanvas` over a bitmap or a
//! recorder). The two draw the same shapes: Vello has one code for them.

use vello_cpu::kurbo::Affine;
use vello_cpu::peniko::FontData;
use vello_cpu::{
    BlurredRoundedRectDraw, Clip, FillDraw, Layer, Paint, RenderContext, Resources, StrokeDraw,
};

use crate::gpu_images::GpuImages;

pub(crate) trait Context {
    /// Whether it draws all there is. Where it doesn't, a playback stops at
    /// the first thing that is [`CpuOnly`](crate::CpuOnly): the CPU has to
    /// draw the whole of it.
    const ALL: bool;
    /// What it keeps from one playback to the next.
    type Resources;
    type Glyphs<'r>: glifo::GlyphRunBackend<'r>
    where
        Self: 'r;

    /// The images it draws as a GPU's textures; `None` if it draws them from
    /// their pixels.
    fn textures(resources: &mut Self::Resources) -> Option<&mut GpuImages>;
    fn width(&self) -> u16;
    fn height(&self) -> u16;
    fn push_clip(&mut self, clip: Clip<'_>, transform: Affine);
    fn pop_clip(&mut self);
    fn push_layer(&mut self, layer: Layer<'_>, transform: Affine);
    fn pop_layer(&mut self);
    fn fill(&mut self, draw: FillDraw<'_>);
    fn stroke(&mut self, draw: StrokeDraw<'_>);
    fn fill_blurred_rounded_rect(&mut self, draw: BlurredRoundedRectDraw<'_>);
    fn glyph_run<'r>(
        &'r mut self,
        resources: &'r mut Self::Resources,
        font: &FontData,
        paint: &'r Paint,
        transform: Affine,
    ) -> glifo::GlyphRunBuilder<'r, Self::Glyphs<'r>>;
}

impl Context for RenderContext {
    const ALL: bool = true;
    type Resources = Resources;
    type Glyphs<'r> = vello_cpu::CpuGlyphRunBackend<'r>;

    fn textures(_: &mut Resources) -> Option<&mut GpuImages> {
        None
    }

    fn width(&self) -> u16 {
        self.width()
    }

    fn height(&self) -> u16 {
        self.height()
    }

    fn push_clip(&mut self, clip: Clip<'_>, transform: Affine) {
        self.push_clip(clip, transform);
    }

    fn pop_clip(&mut self) {
        self.pop_clip();
    }

    fn push_layer(&mut self, layer: Layer<'_>, transform: Affine) {
        self.push_layer(layer, transform);
    }

    fn pop_layer(&mut self) {
        self.pop_layer();
    }

    fn fill(&mut self, draw: FillDraw<'_>) {
        self.fill(draw);
    }

    fn stroke(&mut self, draw: StrokeDraw<'_>) {
        self.stroke(draw);
    }

    fn fill_blurred_rounded_rect(&mut self, draw: BlurredRoundedRectDraw<'_>) {
        self.fill_blurred_rounded_rect(draw);
    }

    fn glyph_run<'r>(
        &'r mut self,
        resources: &'r mut Resources,
        font: &FontData,
        paint: &'r Paint,
        transform: Affine,
    ) -> glifo::GlyphRunBuilder<'r, Self::Glyphs<'r>> {
        self.glyph_run(resources, font, paint, transform, None)
    }
}
