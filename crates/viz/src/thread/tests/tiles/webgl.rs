//! What WebGL drew as pictures of canvases, what waits for those, and canvases' pictures for
//! WebGL.

use std::sync::Weak;

use gfx::RectF;
use protocol::gpu_raster::{PictureForWebGl, PictureOfWebGl, PresentedCanvasId, PresentedPicture};
use protocol::viz::{
    DrawQuad, Material, Presenter, ResourceFormat, ResourceId, SharedImage, SharedImageOf,
    TransferableResource,
};
use protocol::webgl::{CanvasForWebGl, WebGlContextId, WebGlPictureId};

use super::*;
use crate::canvases_for_webgl::AwaitedCanvas;
use crate::webgl_images::Promise;

/// What WebGL drew, this wide.
pub(super) struct Drawn(pub(super) u32);

const fn picture(number: u64) -> WebGlPictureId {
    let context = WebGlContextId(1);
    WebGlPictureId { context, number }
}

/// WebGL has drawn it, this wide: what is left of that.
fn drew(promise: Promise, width: u32) -> Weak<Drawn> {
    let drawn = Arc::new(Drawn(width));
    let left = Arc::downgrade(&drawn);
    promise.keep(Some(drawn));
    left
}

fn width_of(awaited: &AwaitedCanvas) -> Option<u32> {
    assert!(awaited.is_settled());
    Some(awaited.image()?.downcast_ref::<Tile>().unwrap().0)
}

impl Viz {
    fn promise(&self, process: ChildProcessId, number: u64) -> Promise {
        self.webgl.promise(process, picture(number)).unwrap()
    }

    /// What WebGL draws as `number` is to be this picture, this wide.
    fn of_webgl(&self, process: ChildProcessId, mailbox: u64, number: u64, width: u32) {
        let of = PictureOfWebGl {
            mailbox: Mailbox(mailbox),
            picture: picture(number),
            size: Size::new(width, 1),
        };
        self.says_as(canvases_of(process), GpuRasterMsg::WebGl(of));
    }

    /// The renderer's next is to make a picture this wide of what WebGL drew.
    fn made_of_webgl(&self, process: ChildProcessId, of: u32, width: u32) {
        self.did(Did::WebGl(process, of, width));
    }

    /// A context waits for this picture, which its process says is there. What it has of it,
    /// once the other says that it isn't to wait any more.
    fn for_webgl(
        &self,
        process: ChildProcessId,
        mailbox: u64,
    ) -> (Arc<AwaitedCanvas>, Receiver<()>) {
        let (settle, settled) = bounded(1);
        let (give, awaited) = CanvasToGive::new(move || settle.send(()).unwrap());
        let recorder = RasterRecorder::Canvases;
        let msg = GpuRasterMsg::ForWebGl(PictureForWebGl {
            mailbox: Mailbox(mailbox),
            picture: CanvasForWebGl(1),
        });
        self.send(VizMsg::GpuRasterFrom(
            process,
            ToGpuRaster { recorder, msg },
            HeldForRaster(vec![Some(Arc::new(give))]),
        ));
        (awaited, settled)
    }

    /// How wide the picture is that a context of `process` has by that, if it has it.
    fn given(&self, process: ChildProcessId, mailbox: u64) -> (Option<u32>, Arc<AwaitedCanvas>) {
        let (awaited, settled) = self.for_webgl(process, mailbox);
        settled.recv_timeout(BUSY).unwrap();
        (width_of(&awaited), awaited)
    }

    fn destroy(&self, mailbox: u64) {
        let destroy = GpuRasterMsg::DestroyPicture(Mailbox(mailbox));
        self.says_as(canvases_of(ONE), destroy);
    }

    /// The first frame of `sink`, which shows these of its process's canvases' pictures.
    fn shows(&self, sink: FrameSinkId, pictures: &[u64]) {
        let mut frame = solid_frame(1, Color::BLACK);
        let resource = |&picture| TransferableResource {
            id: ResourceId(picture),
            size: Size::new(1, 1),
            format: ResourceFormat::Rgba8Premul,
            shared_image: SharedImage {
                of: SharedImageOf::Canvases,
                ..SharedImage::from_mailbox(Mailbox(picture))
            },
        };
        frame.resource_list = pictures.iter().map(resource).collect();
        let submit = CompositorFrameSinkMsg::SubmitCompositorFrame {
            local_surface_id: LocalSurfaceId::default(),
            frame,
        };
        self.send(VizMsg::FrameSink(sink, submit));
    }
}

/// A batch is lent what WebGL drew as any other picture of canvases, and it is read as one. It
/// is its context's again as soon as that is made.
#[test]
fn what_webgl_drew_is_a_picture_of_canvases() {
    let viz = Viz::new(true, SharedImageLimits::default(), []);
    viz.connect(ONE);
    let drawn = drew(viz.promise(ONE, 1), 100);
    assert_eq!(drawn.strong_count(), 1);
    viz.of_webgl(ONE, 5, 1, 10);
    viz.made_of_webgl(ONE, 100, 10);
    viz.pictures(ONE, &[(6, 60)], &[(9, 5)]);
    viz.drew_pictures(ONE, &[60], &[(9, Some(10))]);
    assert_eq!(drawn.strong_count(), 0);
    viz.asks(ONE, rows(5, 0));
    viz.reads(10).done(None);
    viz.told_rows(ONE, rows(5, 0), None);
    viz.shows(TAB, &[5]);
    assert_eq!(viz.shown.recv_timeout(BUSY), Ok(TAB));
    viz.end();
}

/// Its process hears nothing of one that isn't there: that WebGL never drew, that it isn't
/// promised, or is another process's, or that the GPU makes none of. Its room is free again.
#[test]
fn what_webgl_didnt_draw_is_no_picture() {
    let limits = SharedImageLimits {
        canvas_bytes_per_client: 20 * 4,
        ..SharedImageLimits::default()
    };
    let GpuRasterClientMsg::On { image_bytes, .. } = ON else {
        unreachable!();
    };
    let on = GpuRasterClientMsg::On {
        image_bytes,
        canvas_bytes: 20 * 4,
    };
    let mut viz = Viz::new(true, limits, []);
    viz.compile();
    for process in [ONE, OTHER] {
        viz.connect(process);
        viz.told(Told::GpuRaster(process, on));
    }
    viz.promise(ONE, 1).keep(None);
    drop(viz.promise(ONE, 2));
    let others = drew(viz.promise(OTHER, 3), 100);
    drew(viz.promise(ONE, 4), 101);
    for (number, width) in [(1, 2), (2, 2), (3, 2), (4, NOT_MADE)] {
        viz.of_webgl(ONE, number, number, width);
    }
    viz.made_of_webgl(ONE, 101, NOT_MADE);
    viz.asks(ONE, rows(4, 0));
    viz.told_rows(ONE, rows(4, 0), None);
    // Heard after what came of the others is.
    drew(viz.promise(OTHER, 5), 102);
    viz.of_webgl(OTHER, 5, 5, FAILS);
    viz.made_of_webgl(OTHER, 102, FAILS);
    viz.told(Told::GpuRaster(OTHER, OFF));
    viz.told_of_lost([OTHERS]);
    viz.pictures(ONE, &[(7, 20)], &[(9, 1), (8, 2), (7, 3), (6, 4)]);
    let lent = [(9, None), (8, None), (7, None), (6, None)];
    viz.drew_pictures(ONE, &[20], &lent);
    assert_eq!(others.strong_count(), 1);
    assert!(viz.webgl.take(OTHER, picture(3)).is_some());
    viz.end();
}

/// There is so much room for them, with the other pictures of its canvases. What there is none
/// for is no longer promised either.
#[test]
fn what_webgl_drew_takes_the_room_of_canvases() {
    let limits = SharedImageLimits {
        canvas_bytes_per_client: 80,
        ..SharedImageLimits::default()
    };
    let viz = Viz::new(true, limits, []);
    viz.pictures(ONE, &[(1, 10)], &[]);
    viz.drew_pictures(ONE, &[10], &[]);
    let promises = [2, 3].map(|number| viz.promise(ONE, number));
    viz.of_webgl(ONE, 2, 2, 10);
    viz.of_webgl(ONE, 3, 3, 1);
    let bad = FrameSinkBadMessage::SharedImagesPastLimit;
    viz.told(Told::BadMessage(ONE, bad));
    assert!(viz.webgl.take(ONE, picture(3)).is_none());
    drop(promises);
    viz.end();
}

/// Once the GPU couldn't make one, its process draws its canvases itself, and hears so.
#[test]
fn a_process_hears_that_what_webgl_drew_failed() {
    let mut viz = Viz::new(true, SharedImageLimits::default(), []);
    viz.connect(ONE);
    viz.compile();
    viz.told(Told::GpuRaster(ONE, ON));
    drew(viz.promise(ONE, 1), 100);
    viz.of_webgl(ONE, 5, 1, FAILS);
    viz.made_of_webgl(ONE, 100, FAILS);
    viz.told(Told::GpuRaster(ONE, OFF));
    viz.told_of_lost([TAB, SUBFRAME]);
    viz.end();
}

/// What is said of a process's canvases after a picture that WebGL has yet to draw is done
/// after it, in its order, with all that there was as it was said. Its tiles and what others
/// have drawn don't wait; nor does a frame, but for one that shows something that waits.
#[test]
fn canvases_wait_for_what_webgl_draws_and_nothing_else_does() {
    let viz = Viz::new(true, SharedImageLimits::default(), []);
    viz.connect(ONE);
    viz.connect(OTHER);
    viz.pictures(ONE, &[(1, 10)], &[]);
    viz.drew_pictures(ONE, &[10], &[]);
    let [first, second] = [1, 2].map(|number| viz.promise(ONE, number));
    viz.of_webgl(ONE, 2, 1, 20);
    viz.pictures(ONE, &[(3, 30)], &[(7, 2), (8, 1)]);
    viz.destroy(2);
    viz.destroy(1);
    viz.says_as(canvases_of(ONE), GpuRasterMsg::LetGo);
    viz.of_webgl(ONE, 4, 2, 40);
    viz.asks(ONE, rows(3, 0));
    viz.pictures(ONE, &[(5, 50)], &[(7, 3), (8, 4)]);

    viz.tiles(ONE, TAB, &[(1, 11)]);
    viz.drew(ONE, &[11]);
    viz.says(ONE, GpuRasterMsg::LetGo);
    viz.did(Did::LetGo(tiles_of(ONE)));
    viz.pictures(OTHER, &[(3, 31)], &[]);
    viz.drew_pictures(OTHER, &[31], &[]);
    viz.asks(OTHER, rows(3, 0));
    viz.reads(31).done(None);
    viz.told_rows(OTHER, rows(3, 0), None);
    viz.shows(TAB, &[3]);
    viz.shows(SUBFRAME, &[5]);
    viz.shows(OTHERS, &[3]);
    assert_eq!(viz.shown.recv_timeout(BUSY), Ok(OTHERS));
    assert!(viz.did.is_empty() && viz.reads.is_empty());

    // The second is there first.
    drew(second, 101);
    viz.shows(sink(0, 1), &[]);
    assert_eq!(viz.shown.recv_timeout(BUSY), Ok(sink(0, 1)));
    assert!(viz.did.is_empty() && viz.reads.is_empty());
    drew(first, 100);
    viz.made_of_webgl(ONE, 100, 20);
    viz.drew_pictures(ONE, &[30], &[(7, Some(20)), (8, Some(10))]);
    // Those that were let go of meanwhile, in any order.
    let mut gone = [(); 2].map(|()| viz.did.recv_timeout(BUSY).unwrap());
    gone.sort_by_key(|did| *did == Did::Drop(20));
    assert_eq!(gone, [10, 20].map(Did::Drop));
    viz.did(Did::LetGo(canvases_of(ONE)));
    viz.made_of_webgl(ONE, 101, 40);
    viz.reads(30).done(None);
    viz.told_rows(ONE, rows(3, 0), None);
    viz.drew_pictures(ONE, &[50], &[(7, Some(30)), (8, Some(40))]);
    let mut shown = [(); 2].map(|()| viz.shown.recv_timeout(BUSY).unwrap());
    shown.sort_unstable_by_key(|sink| sink.sink_id);
    assert_eq!(shown, [TAB, SUBFRAME]);
    // It doesn't wait any more.
    viz.pictures(ONE, &[(6, 60)], &[]);
    viz.drew_pictures(ONE, &[60], &[]);
    viz.end();
}

/// A canvas that is shown past its page.
const PRESENTED: PresentedCanvasId = PresentedCanvasId(4);

impl Viz {
    /// The browser's canvas shows this picture.
    fn presents(&self, mailbox: u64) {
        let picture = PresentedPicture {
            canvas: PRESENTED,
            mailbox: Mailbox(mailbox),
            size: Size::new(1, 1),
        };
        let of = canvases_of(ChildProcessId::BROWSER);
        self.says_as(of, GpuRasterMsg::Present(picture));
    }

    /// `of` has a frame with that canvas.
    fn submits_presented(&self, of: FrameSinkId) {
        let mut frame = solid_frame(1, Color::BLACK);
        let area = RectF::new(0.0, 0.0, 1.0, 1.0);
        frame.render_pass_list[0].quad_list.push(DrawQuad {
            rect: area,
            shared_quad_state: 0,
            material: Material::Presented {
                by: Presenter::Canvas(PRESENTED),
                uv_rect: area,
                nearest_neighbor: false,
            },
        });
        let submit = CompositorFrameSinkMsg::SubmitCompositorFrame {
            local_surface_id: LocalSurfaceId::default(),
            frame,
        };
        self.send(VizMsg::FrameSink(of, submit));
    }

    /// The browser's frame is drawn with that canvas on it, or begun to be.
    fn draws_presented(&self) {
        let before = self.drawn.lock().unwrap().len();
        self.submits_presented(sink(0, 1));
        let deadline = Instant::now() + BUSY;
        while self.drawn.lock().unwrap().len() == before {
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(1));
        }
    }
}

/// What a canvas presents is on the screen with no new frame of the page's, once what it waits
/// for is drawn: till then the one before is, though its process let go of that.
#[test]
fn a_canvas_is_shown_past_its_page_once_it_is_drawn() {
    const PAGE: ChildProcessId = ChildProcessId::BROWSER;
    let viz = Viz::new(true, SharedImageLimits::default(), []);
    viz.connect(PAGE);
    viz.draws_presented();
    drawn_is(&viz.drawn, &[]);
    viz.pictures(PAGE, &[(1, 10)], &[]);
    viz.drew_pictures(PAGE, &[10], &[]);
    viz.presents(1);
    drawn_is(&viz.drawn, &[10]);

    let promise = viz.promise(PAGE, 1);
    viz.of_webgl(PAGE, 2, 1, 20);
    viz.pictures(PAGE, &[(3, 30)], &[(7, 2)]);
    viz.presents(3);
    viz.says_as(canvases_of(PAGE), GpuRasterMsg::DestroyPicture(Mailbox(1)));
    viz.draws_presented();
    drawn_is(&viz.drawn, &[10]);
    assert!(viz.did.is_empty(), "nothing is drawn, nor gone");
    drew(promise, 100);
    drawn_is(&viz.drawn, &[30]);
    viz.end();
}

/// Nobody is asked for more while what a canvas presented waits for the GPU to be done with
/// the frame before: it comes with no frame of its own that would be in the way.
#[test]
fn what_is_presented_is_drawn_before_the_next_is_asked_for() {
    const PAGE: ChildProcessId = ChildProcessId::BROWSER;
    // Longer than the test takes: one who wasn't asked at once may be for all of it.
    let interval = BUSY * 4;
    let (vsync, ticks, _) = FakeVSync::new(interval);
    let viz = Viz::refreshed_by(Box::new(vsync), true, SharedImageLimits::default(), []);
    viz.connect(PAGE);
    let tick = || {
        ticks
            .send(VSyncTick::new(Instant::now(), interval))
            .unwrap();
        let deadline = Instant::now() + BUSY;
        while !ticks.is_empty() {
            assert!(Instant::now() < deadline);
            std::thread::yield_now();
        }
    };
    let asked = |of| assert_eq!(viz.told.recv_timeout(BUSY), Ok(Told::BeginFrame(of)));
    viz.pictures(PAGE, &[(1, 10), (2, 20)], &[]);
    viz.drew_pictures(PAGE, &[10, 20], &[]);
    viz.presents(1);
    let (goes_on, hold) = bounded(0);
    viz.holds.send(hold).unwrap();
    viz.draws_presented();
    drawn_is(&viz.drawn, &[10]);

    let wants = CompositorFrameSinkMsg::SetNeedsBeginFrame(true);
    viz.send(VizMsg::FrameSink(TAB, wants));
    tick();
    asked(TAB);
    viz.presents(2);
    viz.send(VizMsg::FrameSink(
        TAB,
        CompositorFrameSinkMsg::DidNotProduceFrame,
    ));
    assert_eq!(viz.shown.recv_timeout(BUSY), Ok(sink(0, 1)));
    // Viz has done as it was told once it has shown another's first frame.
    for other in [SUBFRAME, OTHERS] {
        tick();
        viz.submits_presented(other);
        assert_eq!(viz.shown.recv_timeout(BUSY), Ok(other));
    }
    assert!(viz.told.is_empty());

    drop(goes_on);
    asked(TAB);
    drawn_is(&viz.drawn, &[20]);
    viz.end();
}

/// A picture is there till it is read, though its process lets go of it while that waits.
#[test]
fn what_is_to_be_read_waits_with_its_picture() {
    let viz = Viz::new(true, SharedImageLimits::default(), []);
    viz.connect(ONE);
    viz.pictures(ONE, &[(1, 10)], &[]);
    viz.drew_pictures(ONE, &[10], &[]);
    let promise = viz.promise(ONE, 1);
    viz.of_webgl(ONE, 2, 1, 20);
    viz.asks(ONE, rows(1, 0));
    viz.destroy(1);
    viz.shows(OTHERS, &[]);
    assert_eq!(viz.shown.recv_timeout(BUSY), Ok(OTHERS));
    assert!(viz.did.is_empty() && viz.reads.is_empty());
    drew(promise, 100);
    viz.made_of_webgl(ONE, 100, 20);
    viz.reads(10).done(None);
    viz.told_rows(ONE, rows(1, 0), None);
    viz.did(Did::Drop(10));
    viz.end();
}

/// What is there is done as far as nothing else is waited for.
#[test]
fn what_waits_goes_on_as_far_as_webgl_has_drawn() {
    let viz = Viz::new(true, SharedImageLimits::default(), []);
    let promises = [1, 2].map(|number| viz.promise(ONE, number));
    for number in [1, 2] {
        let width = u32::try_from(number).unwrap() * 10;
        viz.of_webgl(ONE, number, number, width);
        viz.pictures(ONE, &[(number + 2, width + 1)], &[(9, number)]);
    }
    viz.shows(TAB, &[3]);
    viz.shows(SUBFRAME, &[4]);
    let [first, second] = promises;
    drew(first, 100);
    viz.made_of_webgl(ONE, 100, 10);
    viz.drew_pictures(ONE, &[11], &[(9, Some(10))]);
    assert_eq!(viz.shown.recv_timeout(BUSY), Ok(TAB));
    viz.shows(OTHERS, &[]);
    assert_eq!(viz.shown.recv_timeout(BUSY), Ok(OTHERS));
    assert!(viz.did.is_empty());
    // It never will be there.
    drop(second);
    viz.drew_pictures(ONE, &[21], &[(9, None)]);
    assert_eq!(viz.shown.recv_timeout(BUSY), Ok(SUBFRAME));
    viz.end();
}

/// What waits is given up once its process is gone, and another that is called the same begins
/// anew.
#[test]
fn nothing_is_drawn_for_a_process_that_is_gone_meanwhile() {
    let viz = Viz::new(true, SharedImageLimits::default(), []);
    viz.connect(ONE);
    viz.pictures(ONE, &[(1, 10)], &[]);
    viz.drew_pictures(ONE, &[10], &[]);
    let promise = viz.promise(ONE, 1);
    viz.of_webgl(ONE, 2, 1, 20);
    viz.pictures(ONE, &[(3, 30)], &[(7, 1)]);
    viz.shows(TAB, &[3]);
    viz.send(VizMsg::GpuRasterClient(ONE, None));
    let mut gone = [(); 2].map(|()| viz.did.recv_timeout(BUSY).unwrap());
    gone.sort_by_key(|did| !matches!(did, Did::Drop(_)));
    assert_eq!(gone, [Did::Drop(10), Did::NoMore(ONE, NoMoreTiles::Gone)]);
    viz.connect(ONE);
    viz.pictures(ONE, &[(3, 31)], &[]);
    viz.drew_pictures(ONE, &[31], &[]);
    let drawn = drew(promise, 100);
    // What it was to show never will be.
    assert_eq!(viz.shown.recv_timeout(BUSY), Ok(TAB));
    viz.pictures(ONE, &[(4, 40)], &[]);
    viz.drew_pictures(ONE, &[40], &[]);
    assert_eq!(drawn.strong_count(), 0);
    viz.end();
}

/// A process that says its canvases are lost may have had others made meanwhile.
#[test]
fn pictures_made_after_others_were_lost_stay() {
    let viz = Viz::new(true, SharedImageLimits::default(), []);
    viz.connect(ONE);
    for mailbox in [3, 5] {
        let width = u32::try_from(mailbox).unwrap() * 10;
        viz.pictures(ONE, &[(mailbox, width)], &[]);
        viz.drew_pictures(ONE, &[width], &[]);
    }
    let canvases = canvases_of(ONE);
    viz.says_as(canvases, GpuRasterMsg::DestroyPictures(Mailbox(3)));
    viz.says_as(canvases, GpuRasterMsg::DestroyPictures(Mailbox(5)));
    viz.did(Did::Drop(30));
    viz.pictures(ONE, &[(6, 60)], &[(1, 3), (2, 5)]);
    viz.drew_pictures(ONE, &[60], &[(1, None), (2, Some(50))]);
    viz.end();
}

/// A context that waits for a canvas's picture has it as soon as it is drawn, as long as it
/// wants, though its process lets go of it meanwhile.
#[test]
fn a_canvas_is_given_to_the_context_that_waits_for_it() {
    let mut viz = Viz::new(true, SharedImageLimits::default(), []);
    viz.connect(ONE);
    viz.compile();
    viz.told(Told::GpuRaster(ONE, ON));
    viz.pictures(ONE, &[(1, 10), (2, 20)], &[]);
    let (awaited, settled) = viz.for_webgl(ONE, 2);
    viz.destroy(2);
    viz.drew_pictures(ONE, &[10, 20], &[]);
    settled.recv_timeout(BUSY).unwrap();
    assert_eq!(width_of(&awaited), Some(20));
    // All that was sent before is done by then.
    assert_eq!(viz.given(ONE, 1).0, Some(10));
    assert!(viz.did.is_empty());
    drop(awaited);
    viz.did(Did::Drop(20));
    viz.end();
}

/// The context hears that there is none: of one that its process hasn't, or that the GPU
/// couldn't make.
#[test]
fn a_context_hears_that_a_canvas_isnt_there() {
    let mut viz = Viz::new(true, SharedImageLimits::default(), []);
    viz.compile();
    for process in [ONE, OTHER] {
        viz.connect(process);
        viz.told(Told::GpuRaster(process, ON));
    }
    viz.pictures(ONE, &[(1, 10), (2, NOT_MADE)], &[]);
    viz.drew_pictures(ONE, &[10, NOT_MADE], &[]);
    // A tile of the same number is no canvas.
    viz.tiles(ONE, TAB, &[(4, 11)]);
    viz.drew(ONE, &[11]);
    for (process, mailbox) in [(OTHER, 1), (ONE, 2), (ONE, 3), (ONE, 4)] {
        let (width, _) = viz.given(process, mailbox);
        assert_eq!(width, None, "{process:?} {mailbox}");
    }
    assert_eq!(viz.given(ONE, 1).0, Some(10));
    // Nobody waits for it: as its context was closed.
    let msg = GpuRasterMsg::ForWebGl(PictureForWebGl {
        mailbox: Mailbox(1),
        picture: CanvasForWebGl(1),
    });
    viz.says_as(canvases_of(ONE), msg);
    viz.send(VizMsg::GpuRasterClient(ONE, None));
    viz.did(Did::Drop(10));
    viz.did(Did::NoMore(ONE, NoMoreTiles::Gone));
    assert_eq!(viz.given(ONE, 1).0, None);
    viz.end();
}

/// A canvas that is drawn with what WebGL has yet to draw is there after that, and who waits
/// for it does so as long.
#[test]
fn what_is_for_webgl_waits_for_what_webgl_draws() {
    let mut viz = Viz::new(true, SharedImageLimits::default(), []);
    viz.connect(ONE);
    viz.compile();
    viz.told(Told::GpuRaster(ONE, ON));
    let promises = [1, 2].map(|number| viz.promise(ONE, number));
    viz.of_webgl(ONE, 1, 1, 10);
    viz.pictures(ONE, &[(2, 20)], &[(7, 1)]);
    let (awaited, settled) = viz.for_webgl(ONE, 2);
    viz.destroy(2);
    viz.of_webgl(ONE, 3, 2, 30);
    let (never, is_known) = viz.for_webgl(ONE, 3);
    viz.shows(OTHERS, &[]);
    assert_eq!(viz.shown.recv_timeout(BUSY), Ok(OTHERS));
    assert!(!awaited.is_settled() && settled.is_empty());
    let [first, second] = promises;
    drew(first, 100);
    settled.recv_timeout(BUSY).unwrap();
    assert_eq!(width_of(&awaited), Some(20));
    assert!(!never.is_settled());
    viz.made_of_webgl(ONE, 100, 10);
    viz.drew_pictures(ONE, &[20], &[(7, Some(10))]);
    assert!(viz.did.is_empty(), "the context has it");
    drop(second);
    is_known.recv_timeout(BUSY).unwrap();
    assert_eq!(width_of(&never), None);
    // Once its process is gone nothing will draw it.
    let promise = viz.promise(ONE, 4);
    viz.of_webgl(ONE, 4, 4, 40);
    let (never, is_known) = viz.for_webgl(ONE, 4);
    viz.send(VizMsg::GpuRasterClient(ONE, None));
    is_known.recv_timeout(BUSY).unwrap();
    assert_eq!(width_of(&never), None);
    drop(promise);
    viz.end();
}

/// Its contexts may have no more of a process's canvases than it may have of those, which they
/// could otherwise once it lets go of them.
#[test]
fn contexts_have_so_much_of_a_processs_canvases() {
    let limits = SharedImageLimits {
        canvas_bytes_per_client: 20 * 4,
        ..SharedImageLimits::default()
    };
    let mut viz = Viz::new(true, limits, []);
    viz.compile();
    let GpuRasterClientMsg::On { image_bytes, .. } = ON else {
        unreachable!();
    };
    let on = GpuRasterClientMsg::On {
        image_bytes,
        canvas_bytes: 20 * 4,
    };
    for process in [ONE, OTHER] {
        viz.connect(process);
        viz.told(Told::GpuRaster(process, on));
        viz.pictures(process, &[(1, 10)], &[]);
        viz.drew_pictures(process, &[10], &[]);
    }
    let (width, first) = viz.given(ONE, 1);
    assert_eq!(width, Some(10));
    let (width, second) = viz.given(ONE, 1);
    assert_eq!(width, Some(10));
    assert_eq!(viz.given(ONE, 1).0, None);
    assert_eq!(viz.given(OTHER, 1).0, Some(10));
    drop(first);
    let (width, _third) = viz.given(ONE, 1);
    assert_eq!(width, Some(10));
    assert_eq!(viz.given(ONE, 1).0, None);
    // One that begins anew has none yet.
    viz.send(VizMsg::GpuRasterClient(ONE, None));
    viz.did(Did::NoMore(ONE, NoMoreTiles::Gone));
    viz.connect(ONE);
    viz.told(Told::GpuRaster(ONE, on));
    viz.pictures(ONE, &[(1, 20)], &[]);
    viz.drew_pictures(ONE, &[20], &[]);
    assert_eq!(viz.given(ONE, 1).0, Some(20));
    drop(second);
    viz.end();
}

/// However much its canvases may have, its contexts have no more of it than 1 GiB, which is
/// on no other count.
#[test]
fn contexts_have_a_gigabyte_of_a_processs_canvases_at_most() {
    let limits = SharedImageLimits {
        canvas_bytes_per_client: 4 << 30,
        ..SharedImageLimits::default()
    };
    let viz = Viz::new(true, limits, []);
    viz.connect(ONE);
    let side = 8192;
    let quarter = BatchTile {
        mailbox: Mailbox(1),
        size: Size::new(side, side),
        over: DrawnOver::Nothing,
    };
    viz.batch_of(canvases_of(ONE), None, vec![quarter], &[], &[]);
    viz.drew_pictures(ONE, &[side], &[]);
    viz.pictures(ONE, &[(2, 1)], &[]);
    viz.drew_pictures(ONE, &[1], &[]);
    let four = [(); 4].map(|()| viz.given(ONE, 1));
    assert!(four.iter().all(|(width, _)| *width == Some(side)));
    assert_eq!(viz.given(ONE, 2).0, None);
    viz.end();
}
