//! What WebGL drew as pictures of canvases, and what waits for those.

use std::sync::Weak;

use protocol::gpu_raster::PictureOfWebGl;
use protocol::viz::{ResourceFormat, ResourceId, SharedImage, SharedImageOf, TransferableResource};
use protocol::webgl::{WebGlContextId, WebGlPictureId};

use super::*;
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
