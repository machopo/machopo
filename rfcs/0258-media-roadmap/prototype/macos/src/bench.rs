//! PROTOTYPE (not merged): one window playing a made-up video, drawn one way
//! or another. Decodes nothing.
//!
//!     bench <mode> <window|full> <video height> <fps> <seconds>
//!
//! mode:
//!   still       the page once, no video
//!   composited  as Viz does today: the page and the video into the window's
//!               one `CAMetalLayer`, for each picture
//!   layer       the page once; the video a `CALayer` of its own above it,
//!               whose `contents` is each picture's IOSurface (Chromium's way)
//!   black       the same, with nothing but black behind the video
//!   avlayer     as `black`, but the pictures handed to an
//!               `AVSampleBufferDisplayLayer` (Chromium's way, full screen)
//!   avpage      as `avlayer`, above the page
//!   compare     `black` and `avlayer` in turns, two seconds each: what a
//!               screenshot can't tell, as it is composed anew, the eye can
//!
//! What it is told by the environment:
//!   L3TREE    `remote` (the default): the layers are in a `CAContext` that the
//!             window shows with a `CALayerHost`, as the GPU process's are;
//!             `local`: in the window's own tree
//!   L3TAG     what the pictures say of their colors: `srgb` (the default, as
//!             Chromium: BT.709's primaries and matrix, sRGB's transfer),
//!             `709` (its transfer too: too light), `none`
//!   L3PAGE    the `CAMetalLayer`'s color space: `nil` (the default, as wgpu
//!             leaves it), `srgb`
//!   L3FREEZE  every picture is the first one (to compare colors)
//!   L3BARE    no black window behind to keep other programs from drawing
use std::cell::{Cell, OnceCell, RefCell};
use std::ffi::c_void;
use std::ptr::{self, NonNull};
use std::time::Instant;

use objc2::rc::Retained;
use objc2::runtime::{AnyClass, AnyObject, ProtocolObject};
use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::*;
use objc2_core_foundation::*;
use objc2_core_graphics::*;
use objc2_core_media::*;
use objc2_core_video::*;
use objc2_foundation::*;
use objc2_metal::*;
use objc2_quartz_core::*;

#[link(name = "AVFoundation", kind = "framework")]
unsafe extern "C" {}

const PICTURES: usize = 6;
const SHADER: &str = r#"
#include <metal_stdlib>
using namespace metal;
struct V { float4 p [[position]]; float2 uv; };
vertex V vs(uint i [[vertex_id]], constant float4& rect [[buffer(0)]]) {
  float2 q = float2(i & 1, i >> 1);
  return { float4(mix(rect.x, rect.z, q.x), mix(rect.y, rect.w, q.y), 0, 1), q };
}
constexpr sampler lin(filter::linear, address::clamp_to_edge);
constexpr sampler near(filter::nearest);
fragment float4 fs_page(V v [[stage_in]], texture2d<float> page [[texture(0)]]) {
  return page.sample(near, v.uv);
}
fragment float4 fs_video(V v [[stage_in]], texture2d<float> ty [[texture(0)]], texture2d<float> tuv [[texture(1)]]) {
  float y = (ty.sample(lin, v.uv).r - 16.0/255) * 255.0/219;
  float2 c = (tuv.sample(lin, v.uv).rg - 128.0/255) * 255.0/224;
  return float4(y + 1.5748*c.y, y - 0.1873*c.x - 0.4681*c.y, y + 1.8556*c.x, 1);
}
"#;

fn var(name: &str) -> String {
    std::env::var(name).unwrap_or_default()
}

/// Picture `n`: a gradient with bars that move, in BT.709's limited range.
fn picture(w: usize, h: usize, n: usize, tag: &str) -> CFRetained<CVPixelBuffer> {
    unsafe {
        let none = CFDictionary::<CFString, CFType>::empty();
        let yes = CFBoolean::new(true);
        let attributes = CFDictionary::<CFString, CFType>::from_slices(
            &[
                kCVPixelBufferIOSurfacePropertiesKey,
                kCVPixelBufferMetalCompatibilityKey,
            ],
            &[none.as_ref(), yes.as_ref()],
        );
        let mut made = ptr::null_mut();
        let format = kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange;
        let r = CVPixelBufferCreate(
            None,
            w,
            h,
            format,
            Some(attributes.as_opaque()),
            NonNull::from(&mut made),
        );
        assert_eq!(r, 0, "CVPixelBufferCreate");
        let buffer = CFRetained::from_raw(NonNull::new(made).unwrap());
        CVPixelBufferLockBaseAddress(&buffer, CVPixelBufferLockFlags(0));
        let plane = |i| {
            let stride = CVPixelBufferGetBytesPerRowOfPlane(&buffer, i);
            let rows = CVPixelBufferGetHeightOfPlane(&buffer, i);
            let at = CVPixelBufferGetBaseAddressOfPlane(&buffer, i).cast::<u8>();
            (std::slice::from_raw_parts_mut(at, stride * rows), stride)
        };
        let (luma, stride) = plane(0);
        for y in 0..h {
            for x in 0..w {
                let bar = ((x + n * w / PICTURES / 4) / (w / 24)) & 1;
                luma[y * stride + x] = (16 + (x * 150 / w) + bar * 60) as u8;
            }
        }
        let (chroma, stride) = plane(1);
        for y in 0..h / 2 {
            for x in 0..w / 2 {
                chroma[y * stride + x * 2] = (60 + y * 2 * 130 / h) as u8;
                chroma[y * stride + x * 2 + 1] = (190 - x * 2 * 120 / w) as u8;
            }
        }
        CVPixelBufferUnlockBaseAddress(&buffer, CVPixelBufferLockFlags(0));
        if tag != "none" {
            let transfer = if tag == "709" {
                kCVImageBufferTransferFunction_ITU_R_709_2
            } else {
                kCVImageBufferTransferFunction_sRGB
            };
            let surface = CVPixelBufferGetIOSurface(Some(&buffer)).unwrap();
            for (key, name, value) in [
                (
                    kCVImageBufferColorPrimariesKey,
                    "IOSurfaceColorPrimaries",
                    kCVImageBufferColorPrimaries_ITU_R_709_2,
                ),
                (
                    kCVImageBufferTransferFunctionKey,
                    "IOSurfaceTransferFunction",
                    transfer,
                ),
                (
                    kCVImageBufferYCbCrMatrixKey,
                    "IOSurfaceYCbCrMatrix",
                    kCVImageBufferYCbCrMatrix_ITU_R_709_2,
                ),
            ] {
                buffer.set_attachment(key, value.as_ref(), CVAttachmentMode::ShouldPropagate);
                surface.set_value(&CFString::from_str(name), value.as_ref());
            }
            if tag != "709" {
                surface.set_value(
                    &CFString::from_str("IOSurfaceColorSpace"),
                    kCGColorSpaceSRGB.as_ref(),
                );
            }
        }
        buffer
    }
}

type Texture = Retained<ProtocolObject<dyn MTLTexture>>;
type Pipeline = Retained<ProtocolObject<dyn MTLRenderPipelineState>>;

struct Metal {
    queue: Retained<ProtocolObject<dyn MTLCommandQueue>>,
    device: Retained<ProtocolObject<dyn MTLDevice>>,
    page: Pipeline,
    video: Pipeline,
}

impl Metal {
    fn new() -> Self {
        let device = MTLCreateSystemDefaultDevice().unwrap();
        let library = device
            .newLibraryWithSource_options_error(&NSString::from_str(SHADER), None)
            .unwrap();
        let pipeline = |fragment: &str| {
            let d = MTLRenderPipelineDescriptor::new();
            d.setVertexFunction(library.newFunctionWithName(ns_string!("vs")).as_deref());
            d.setFragmentFunction(
                library
                    .newFunctionWithName(&NSString::from_str(fragment))
                    .as_deref(),
            );
            unsafe { d.colorAttachments().objectAtIndexedSubscript(0) }
                .setPixelFormat(MTLPixelFormat::BGRA8Unorm);
            device
                .newRenderPipelineStateWithDescriptor_error(&d)
                .unwrap()
        };
        let (page, video) = (pipeline("fs_page"), pipeline("fs_video"));
        Self {
            queue: device.newCommandQueue().unwrap(),
            device,
            page,
            video,
        }
    }

    fn descriptor(format: MTLPixelFormat, w: usize, h: usize) -> Retained<MTLTextureDescriptor> {
        unsafe {
            MTLTextureDescriptor::texture2DDescriptorWithPixelFormat_width_height_mipmapped(
                format, w, h, false,
            )
        }
    }

    /// What a page is: white, with lines of text (dark bars), that never change.
    fn page_texture(&self, w: usize, h: usize) -> Texture {
        let mut pixels = vec![255u8; w * h * 4];
        for y in 0..h {
            for x in 0..w {
                let line = y % 40 < 18 && x % 23 < 15 && x > 40 && x < w - 40;
                let color = if line { [60, 50, 40] } else { [250, 246, 240] };
                pixels[(y * w + x) * 4..][..3].copy_from_slice(&color);
            }
        }
        let texture = self
            .device
            .newTextureWithDescriptor(&Self::descriptor(MTLPixelFormat::BGRA8Unorm, w, h))
            .unwrap();
        let all = MTLRegion {
            origin: MTLOrigin { x: 0, y: 0, z: 0 },
            size: MTLSize {
                width: w,
                height: h,
                depth: 1,
            },
        };
        unsafe {
            texture.replaceRegion_mipmapLevel_withBytes_bytesPerRow(
                all,
                0,
                NonNull::new(pixels.as_mut_ptr().cast()).unwrap(),
                w * 4,
            );
        }
        texture
    }

    fn planes(&self, buffer: &CVPixelBuffer) -> [Texture; 2] {
        let surface = CVPixelBufferGetIOSurface(Some(buffer)).unwrap();
        [(0, MTLPixelFormat::R8Unorm), (1, MTLPixelFormat::RG8Unorm)].map(|(plane, format)| {
            let (w, h) = (
                surface.width_of_plane(plane),
                surface.height_of_plane(plane),
            );
            self.device
                .newTextureWithDescriptor_iosurface_plane(
                    &Self::descriptor(format, w, h),
                    &surface,
                    plane,
                )
                .unwrap()
        })
    }

    /// Draws the page, and `video` in `rect` (in clip space), into `layer`.
    fn draw(&self, layer: &CAMetalLayer, page: &Texture, video: Option<(&[Texture; 2], [f32; 4])>) {
        let Some(drawable) = layer.nextDrawable() else {
            return;
        };
        let pass = MTLRenderPassDescriptor::new();
        let color = unsafe { pass.colorAttachments().objectAtIndexedSubscript(0) };
        color.setTexture(Some(&drawable.texture()));
        color.setLoadAction(MTLLoadAction::Clear);
        color.setStoreAction(MTLStoreAction::Store);
        let commands = self.queue.commandBuffer().unwrap();
        let encoder = commands.renderCommandEncoderWithDescriptor(&pass).unwrap();
        let quad = |pipeline: &Pipeline, rect: [f32; 4], textures: &[Texture]| unsafe {
            encoder.setRenderPipelineState(pipeline);
            encoder.setVertexBytes_length_atIndex(NonNull::from(&rect).cast(), 16, 0);
            for (i, t) in textures.iter().enumerate() {
                encoder.setFragmentTexture_atIndex(Some(t), i);
            }
            encoder.drawPrimitives_vertexStart_vertexCount(MTLPrimitiveType::TriangleStrip, 0, 4);
        };
        quad(
            &self.page,
            [-1.0, 1.0, 1.0, -1.0],
            std::slice::from_ref(page),
        );
        if let Some((planes, rect)) = video {
            quad(&self.video, rect, planes);
        }
        encoder.endEncoding();
        commands.presentDrawable(ProtocolObject::from_ref(&*drawable));
        commands.commit();
    }
}

/// `root` in a context of its own, and the layer that shows it, as
/// `RemoteLayerPresenter` and `RemoteLayerHost` do between two processes.
fn hosted(root: &CALayer) -> (Retained<AnyObject>, Retained<CALayer>) {
    unsafe {
        let connection: unsafe extern "C" fn() -> u32 = std::mem::transmute::<*mut c_void, _>(
            libc::dlsym(libc::RTLD_DEFAULT, c"CGSMainConnectionID".as_ptr()),
        );
        let options = NSDictionary::<NSString, AnyObject>::new();
        let context: Retained<AnyObject> = msg_send![
            AnyClass::get(c"CAContext").unwrap(), contextWithCGSConnection: connection(), options: &*options
        ];
        let _: () = msg_send![&*context, setLayer: root];
        let id: u32 = msg_send![&*context, contextId];
        let host: Retained<CALayer> = msg_send![AnyClass::get(c"CALayerHost").unwrap(), new];
        let _: () = msg_send![&*host, setContextId: id];
        (context, host)
    }
}

fn place(layer: &CALayer, rect: CGRect) {
    layer.setAnchorPoint(CGPoint::new(0.0, 0.0));
    layer.setPosition(rect.origin);
    layer.setBounds(CGRect::new(CGPoint::new(0.0, 0.0), rect.size));
}

/// Changes layers with no animation, and sends it to the window server.
fn change(what: impl FnOnce()) {
    CATransaction::begin();
    CATransaction::setDisableActions(true);
    what();
    CATransaction::commit();
    CATransaction::flush();
}

struct Args {
    mode: String,
    full: bool,
    height: usize,
    fps: f64,
    seconds: f64,
}

struct Playing {
    metal: Metal,
    layer: Retained<CAMetalLayer>,
    page: Texture,
    pictures: Vec<CFRetained<CVPixelBuffer>>,
    planes: Vec<[Texture; 2]>,
    /// The video's own layer, where it has one.
    video: Option<Retained<CALayer>>,
    /// What `compare` shows in turns with `video`.
    other: Option<Retained<CALayer>>,
    clip: [f32; 4],
    since: Instant,
    /// Kept: it shows its layer while it lives.
    _context: Option<Retained<AnyObject>>,
}

struct Ivars {
    args: Args,
    window: Retained<NSWindow>,
    view: Retained<NSView>,
    playing: OnceCell<Playing>,
    link: RefCell<Option<Retained<CADisplayLink>>>,
    shown: Cell<usize>,
    last: Cell<Option<usize>>,
    /// How often it was looked whether the window is full screen yet.
    looked: Cell<usize>,
}

define_class!(
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    struct Flipped;
    impl Flipped {
        // As winit's view is.
        #[unsafe(method(isFlipped))]
        fn is_flipped(&self) -> bool {
            true
        }
    }
);

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = Ivars]
    struct Player;
    impl Player {
        #[unsafe(method(begin:))]
        fn begin(&self, _: Option<&AnyObject>) {
            let ivars = self.ivars();
            let is_full = || ivars.window.styleMask().contains(NSWindowStyleMask::FullScreen);
            if !ivars.args.full || (is_full() && ivars.looked.get() > 0) {
                return self.start();
            }
            if is_full() {
                // Once more, when the system has done moving it there.
                ivars.looked.set(1);
                return self.after(1.0, sel!(begin:));
            }
            // It does nothing while the last one's is still leaving.
            ivars.window.toggleFullScreen(None);
            self.after(1.5, sel!(begin:));
        }
        #[unsafe(method(tick:))]
        fn tick(&self, _: &CADisplayLink) {
            self.show();
        }
        #[unsafe(method(finish:))]
        fn finish(&self, _: Option<&AnyObject>) {
            let took = self.ivars().playing.get().unwrap().since.elapsed().as_secs_f64();
            let shown = self.ivars().shown.get();
            println!("{shown} pictures, {:.1} a second", shown as f64 / took);
            std::process::exit(0);
        }
    }
);

impl Player {
    fn after(&self, seconds: f64, what: objc2::runtime::Sel) {
        let none: Option<&AnyObject> = None;
        unsafe {
            let _: () =
                msg_send![self, performSelector: what, withObject: none, afterDelay: seconds];
        }
    }

    fn start(&self) {
        let ivars = self.ivars();
        let args = &ivars.args;
        let scale = ivars.window.backingScaleFactor();
        let size = ivars.view.bounds().size;
        let (w, h) = (
            (size.width * scale) as usize,
            (size.height * scale) as usize,
        );
        let (vw, vh) = (args.height * 16 / 9, args.height);
        // As large as it is, or as fits; in the middle, on whole pixels.
        let fit = if args.full {
            (w as f64 / vw as f64).min(h as f64 / vh as f64)
        } else {
            1.0
        };
        let shown = ((vw as f64 * fit).round(), (vh as f64 * fit).round());
        let at = (
            ((w as f64 - shown.0) / 2.0).floor(),
            ((h as f64 - shown.1) / 2.0).floor(),
        );
        let (fw, fh) = (w as f64, h as f64);
        let clip = [
            at.0 / fw * 2.0 - 1.0,
            1.0 - at.1 / fh * 2.0,
            (at.0 + shown.0) / fw * 2.0 - 1.0,
            1.0 - (at.1 + shown.1) / fh * 2.0,
        ]
        .map(|v| v as f32);
        println!(
            "window {}; {w}x{h} at {scale}; video {vw}x{vh} at {},{} as {}x{}",
            ivars.window.windowNumber(),
            at.0,
            at.1,
            shown.0,
            shown.1
        );

        let metal = Metal::new();
        let layer = CAMetalLayer::new();
        layer.setDevice(Some(&metal.device));
        layer.setPixelFormat(MTLPixelFormat::BGRA8Unorm);
        layer.setDrawableSize(CGSize::new(fw, fh));
        layer.setFramebufferOnly(true);
        layer.setOpaque(true);
        layer.setContentsScale(scale);
        if var("L3PAGE") == "srgb" {
            layer.setColorspace(
                CGColorSpace::with_name(Some(unsafe { kCGColorSpaceSRGB })).as_deref(),
            );
        }
        let frozen = !var("L3FREEZE").is_empty();
        let tag = var("L3TAG");
        let pictures: Vec<_> = (0..PICTURES)
            .map(|n| picture(vw, vh, if frozen { 0 } else { n }, &tag))
            .collect();
        let planes = pictures.iter().map(|p| metal.planes(p)).collect();
        let page = metal.page_texture(w, h);

        let mode = args.mode.as_str();
        let own = !matches!(mode, "still" | "composited");
        let paged = !matches!(mode, "black" | "avlayer" | "compare");
        let other = (mode == "compare").then(CALayer::new);
        let video: Option<Retained<CALayer>> = own.then(|| {
            if is_av(mode) {
                unsafe { msg_send![AnyClass::get(c"AVSampleBufferDisplayLayer").unwrap(), new] }
            } else {
                CALayer::new()
            }
        });
        let everything = CGRect::new(CGPoint::new(0.0, 0.0), size);
        let root = CALayer::new();
        let mut context = None;
        let backing = ivars.view.layer().unwrap();
        change(|| {
            let black = CGColor::new_srgb(0.0, 0.0, 0.0, 1.0);
            root.setBackgroundColor(Some(&black));
            backing.setBackgroundColor(Some(&black));
            place(&root, everything);
            if paged {
                place(&layer, everything);
                root.addSublayer(&layer);
            }
            for video in [&other, &video].into_iter().flatten() {
                video.setOpaque(true);
                place(
                    video,
                    CGRect::new(
                        CGPoint::new(at.0 / scale, at.1 / scale),
                        CGSize::new(shown.0 / scale, shown.1 / scale),
                    ),
                );
                root.addSublayer(video);
            }
            if var("L3TREE") == "local" {
                backing.addSublayer(&root);
            } else {
                let (kept, host) = hosted(&root);
                place(&host, everything);
                backing.addSublayer(&host);
                context = Some(kept);
            }
        });
        if paged {
            metal.draw(&layer, &page, None);
        }
        let playing = Playing {
            metal,
            layer,
            page,
            pictures,
            planes,
            video,
            other,
            clip,
            since: Instant::now(),
            _context: context,
        };
        assert!(ivars.playing.set(playing).is_ok());
        if mode != "still" {
            let link = unsafe { ivars.view.displayLinkWithTarget_selector(self, sel!(tick:)) };
            let fps = args.fps as f32;
            link.setPreferredFrameRateRange(CAFrameRateRange {
                minimum: fps,
                maximum: fps,
                preferred: fps,
            });
            unsafe { link.addToRunLoop_forMode(&NSRunLoop::mainRunLoop(), NSRunLoopCommonModes) };
            ivars.link.replace(Some(link));
        }
        self.after(args.seconds, sel!(finish:));
    }

    fn show(&self) {
        let ivars = self.ivars();
        let p = ivars.playing.get().unwrap();
        // By the clock, half a refresh early: a tick that is a little late
        // doesn't take the one before's picture.
        let n = (p.since.elapsed().as_secs_f64() * ivars.args.fps + 0.5) as usize;
        if ivars.last.replace(Some(n)) == Some(n) {
            return;
        }
        ivars.shown.set(ivars.shown.get() + 1);
        let i = n % PICTURES;
        let Some(video) = &p.video else {
            return p
                .metal
                .draw(&p.layer, &p.page, Some((&p.planes[i], p.clip)));
        };
        if let Some(other) = &p.other {
            let ours = p.since.elapsed().as_secs() / 2 % 2 == 0;
            if video.isHidden() != ours {
                change(|| {
                    video.setHidden(ours);
                    other.setHidden(!ours);
                });
            }
            if ours {
                return contents(other, &p.pictures[i]);
            }
        }
        if is_av(&ivars.args.mode) {
            return enqueue(video, &p.pictures[i]);
        }
        contents(video, &p.pictures[i]);
    }
}

/// Shows `picture`'s IOSurface in `layer`.
fn contents(layer: &CALayer, picture: &CVPixelBuffer) {
    let surface = CVPixelBufferGetIOSurface(Some(picture)).unwrap();
    change(|| unsafe {
        let contents: &CFType = surface.as_ref();
        layer.setContents(Some(contents.as_ref()));
    });
}

/// Whether `mode` has an `AVSampleBufferDisplayLayer`.
fn is_av(mode: &str) -> bool {
    mode.starts_with("av") || mode == "compare"
}

/// Hands `picture` to `layer`, to show at once (Chromium's
/// `AVSampleBufferDisplayLayerEnqueueCVPixelBuffer`).
fn enqueue(layer: &CALayer, picture: &CVPixelBuffer) {
    unsafe {
        let mut format = ptr::null();
        assert_eq!(
            CMVideoFormatDescriptionCreateForImageBuffer(None, picture, NonNull::from(&mut format)),
            0
        );
        let format = CFRetained::from_raw(NonNull::new(format.cast_mut()).unwrap());
        let mut timing = CMSampleTimingInfo {
            duration: kCMTimeInvalid,
            presentationTimeStamp: CMTime::new(0, 1),
            decodeTimeStamp: kCMTimeInvalid,
        };
        let mut sample = ptr::null_mut();
        let r = CMSampleBuffer::create_ready_with_image_buffer(
            None,
            picture,
            &format,
            NonNull::from(&mut timing),
            NonNull::from(&mut sample),
        );
        assert_eq!(r, 0, "CMSampleBufferCreateReadyWithImageBuffer");
        let sample = CFRetained::from_raw(NonNull::new(sample).unwrap());
        let attachments = sample.sample_attachments_array(true).unwrap();
        let first = attachments.value_at_index(0).cast::<CFMutableDictionary>();
        CFMutableDictionary::set_value(
            Some(&*first),
            ptr::from_ref(kCMSampleAttachmentKey_DisplayImmediately).cast(),
            ptr::from_ref(CFBoolean::new(true)).cast(),
        );
        let renderer: Retained<AnyObject> = msg_send![layer, sampleBufferRenderer];
        let _: () = msg_send![&*renderer, enqueueSampleBuffer: &*sample];
        let status: isize = msg_send![&*renderer, status];
        assert_ne!(status, 2, "the layer failed");
    }
}

fn window(mtm: MainThreadMarker, frame: NSRect, style: NSWindowStyleMask) -> Retained<NSWindow> {
    let window = unsafe {
        NSWindow::initWithContentRect_styleMask_backing_defer(
            NSWindow::alloc(mtm),
            frame,
            style,
            NSBackingStoreType::Buffered,
            false,
        )
    };
    unsafe { window.setReleasedWhenClosed(false) };
    window.setBackgroundColor(Some(&NSColor::blackColor()));
    window
}

fn main() {
    let a: Vec<String> = std::env::args().skip(1).collect();
    let [mode, place_, height, fps, seconds] = &a[..] else {
        panic!(
            "bench <still|composited|layer|black|avlayer|avpage|compare> <window|full> <video height> <fps> <seconds>"
        )
    };
    let args = Args {
        mode: mode.clone(),
        full: place_ == "full",
        height: height.parse().unwrap(),
        fps: fps.parse().unwrap(),
        seconds: seconds.parse().unwrap(),
    };
    let mtm = MainThreadMarker::new().unwrap();
    let app = NSApplication::sharedApplication(mtm);
    app.setActivationPolicy(NSApplicationActivationPolicy::Regular);
    app.finishLaunching();
    let screen = NSScreen::mainScreen(mtm).unwrap();
    let (scale, all) = (screen.backingScaleFactor(), screen.frame());
    let size = CGSize::new(2560.0 / scale, 1440.0 / scale);
    let middle = CGPoint::new(
        ((all.size.width - size.width) / 2.0).floor(),
        ((all.size.height - size.height) / 2.0).floor(),
    );
    let style =
        NSWindowStyleMask::Titled | NSWindowStyleMask::Closable | NSWindowStyleMask::Resizable;
    let main = window(mtm, NSRect::new(middle, size), style);
    main.setTitle(ns_string!("PROTOTYPE: a video in a layer of its own"));
    main.setCollectionBehavior(NSWindowCollectionBehavior::FullScreenPrimary);
    let view: Retained<Flipped> = unsafe {
        msg_send![Flipped::alloc(mtm), initWithFrame: NSRect::new(CGPoint::new(0.0, 0.0), size)]
    };
    view.setWantsLayer(true);
    main.setContentView(Some(&view));
    // What other windows change is then not on the screen, and most of them
    // stop drawing.
    let backdrop = (!args.full && var("L3BARE").is_empty()).then(|| {
        let backdrop = window(mtm, all, NSWindowStyleMask::Borderless);
        backdrop.orderFrontRegardless();
        backdrop
    });
    main.makeKeyAndOrderFront(None);
    main.orderFrontRegardless();
    #[expect(
        deprecated,
        reason = "a program started by a terminal isn't given the focus otherwise"
    )]
    app.activateIgnoringOtherApps(true);
    let ivars = Ivars {
        args,
        window: main,
        view: Retained::into_super(view),
        playing: OnceCell::new(),
        link: RefCell::new(None),
        shown: Cell::new(0),
        last: Cell::new(None),
        looked: Cell::new(0),
    };
    let player = Player::alloc(mtm).set_ivars(ivars);
    let player: Retained<Player> = unsafe { msg_send![super(player), init] };
    player.after(0.3, sel!(begin:));
    app.run();
    drop(backdrop);
}
