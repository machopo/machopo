use std::time::Duration;

use crossbeam_channel::Receiver;
use protocol::viz::{FrameSinkId, Mailbox};

use super::*;

/// Three rows of 8 bytes.
const SIZE: Size = Size::new(2, 3);

/// Longer than a thread waits for its turn to run, however busy the machine is.
const WAIT: Duration = Duration::from_secs(30);

/// The way to a GPU process that the test is.
struct ToTest {
    open: Arc<Mutex<Option<u64>>>,
    asked: Sender<(u64, ToGpuRaster)>,
}

impl ReadbackChannel for ToTest {
    fn open_channel(&self) -> Option<u64> {
        *self.open.lock().unwrap()
    }

    fn send(&self, channel: u64, msg: ToGpuRaster) -> Result<(), SendError> {
        self.asked.send((channel, msg)).map_err(|_| SendError::Gone)
    }
}

struct Gpu {
    readback: CanvasReadback,
    open: Arc<Mutex<Option<u64>>>,
    asked: Receiver<(u64, ToGpuRaster)>,
}

/// The rows of picture `picture` from `from` on.
fn rows_of(picture: u64, from: u32) -> CanvasRead {
    CanvasRead {
        sink: FrameSinkId {
            client_id: 2,
            sink_id: 1,
        },
        picture: Mailbox(picture),
        from,
    }
}

impl Gpu {
    /// Whose channel is number 1.
    fn new() -> Self {
        let open = Arc::new(Mutex::new(Some(1)));
        let (to_test, asked) = bounded(8);
        let channel = ToTest {
            open: open.clone(),
            asked: to_test,
        };
        Self {
            readback: CanvasReadback::new(channel),
            open,
            asked,
        }
    }

    /// It is asked for `read`, by channel `channel`.
    fn is_asked(&self, channel: u64, read: CanvasRead) {
        let (by, ToGpuRaster { recorder, msg }) = self.asked.recv_timeout(WAIT).unwrap();
        assert!(matches!(msg, GpuRasterMsg::Read(asked) if asked == read));
        assert_eq!((by, recorder), (channel, RasterRecorder::Canvases));
    }

    /// It answers that with `rows`, by channel `channel`.
    fn says(&self, channel: u64, read: CanvasRead, rows: Option<&[u8]>) {
        let rows = rows.map(|rows| BoundedBigBuffer::try_new(rows.to_vec()).unwrap());
        self.readback.received(channel, CanvasRows { read, rows });
    }
}

/// What reading the picture 5 comes to, if the GPU process does `answers` meanwhile.
fn read(gpu: &Gpu, answers: impl FnOnce()) -> Option<Vec<u8>> {
    std::thread::scope(|scope| {
        let read = scope.spawn(|| gpu.readback.read(rows_of(5, 0), SIZE));
        answers();
        read.join().unwrap()
    })
}

/// It is asked for the rows after those that it gave, till there are all.
#[test]
fn a_picture_is_read_in_parts() {
    let gpu = Gpu::new();
    let first: Vec<u8> = (0..16).collect();
    let pixels = read(&gpu, || {
        gpu.is_asked(1, rows_of(5, 0));
        gpu.says(1, rows_of(5, 0), Some(&first));
        gpu.is_asked(1, rows_of(5, 2));
        gpu.says(1, rows_of(5, 2), Some(&[9; 8]));
    });
    assert_eq!(pixels, Some([&first[..], &[9; 8]].concat()));
    assert!(gpu.asked.is_empty());
}

/// There is nothing where it says so, or gives what can't be rows that are left. It is
/// asked for no more of them, and for others as before.
#[test]
fn what_isnt_rows_of_the_picture_is_nothing() {
    let gpu = Gpu::new();
    for rows in [None, Some(&[][..]), Some(&[1; 7]), Some(&[1; 32])] {
        let pixels = read(&gpu, || {
            gpu.is_asked(1, rows_of(5, 0));
            gpu.says(1, rows_of(5, 0), rows);
        });
        assert_eq!(pixels, None, "{rows:?}");
        let second = read(&gpu, || {
            gpu.is_asked(1, rows_of(5, 0));
            gpu.says(1, rows_of(5, 0), Some(&[1; 8]));
            gpu.is_asked(1, rows_of(5, 1));
            gpu.says(1, rows_of(5, 1), rows);
        });
        assert_eq!(second, None, "{rows:?}");
    }
    let pixels = read(&gpu, || {
        gpu.is_asked(1, rows_of(5, 0));
        gpu.says(1, rows_of(5, 0), Some(&[1; 24]));
    });
    assert_eq!(pixels, Some(vec![1; 24]));
}

/// Only what answers the question is the answer: nothing of another picture, of other rows,
/// or by another channel.
#[test]
fn what_no_one_asked_for_is_no_answer() {
    let gpu = Gpu::new();
    gpu.says(1, rows_of(5, 0), Some(&[3; 24]));
    let pixels = read(&gpu, || {
        gpu.is_asked(1, rows_of(5, 0));
        gpu.says(1, rows_of(6, 0), Some(&[4; 24]));
        gpu.says(1, rows_of(5, 1), Some(&[4; 24]));
        gpu.says(2, rows_of(5, 0), Some(&[4; 24]));
        gpu.says(1, rows_of(5, 0), Some(&[1; 24]));
    });
    assert_eq!(pixels, Some(vec![1; 24]));
}

/// Nobody waits for a GPU process that has gone, or isn't there; the next one is asked as
/// this was. That another's channel is over changes nothing.
#[test]
fn nobody_waits_for_a_gpu_process_that_is_gone() {
    let gpu = Gpu::new();
    let gone = read(&gpu, || {
        gpu.is_asked(1, rows_of(5, 0));
        gpu.readback.gone(1);
    });
    assert_eq!(gone, None);
    *gpu.open.lock().unwrap() = None;
    assert_eq!(read(&gpu, || {}), None);
    assert!(gpu.asked.is_empty());
    *gpu.open.lock().unwrap() = Some(2);
    let pixels = read(&gpu, || {
        gpu.is_asked(2, rows_of(5, 0));
        gpu.readback.gone(1);
        gpu.says(2, rows_of(5, 0), Some(&[1; 24]));
    });
    assert_eq!(pixels, Some(vec![1; 24]));
    // Its channel is over as it is asked.
    let Gpu {
        readback, asked, ..
    } = gpu;
    drop(asked);
    assert_eq!(readback.read(rows_of(5, 0), SIZE), None);
    assert!(readback.asked().is_none());
}

/// Threads that read at a time take turns: the GPU process is asked for nothing before it has
/// answered what it was asked last, all of the first picture included.
#[test]
fn threads_take_turns() {
    let gpu = Gpu::new();
    let read = |picture| gpu.readback.read(rows_of(picture, 0), SIZE);
    std::thread::scope(|scope| {
        let threads = [5, 6].map(|picture| (picture, scope.spawn(move || read(picture))));
        for _ in 0..2 {
            let (_, asked) = gpu.asked.recv_timeout(WAIT).unwrap();
            let GpuRasterMsg::Read(asked) = asked.msg else {
                panic!("{asked:?}");
            };
            let Mailbox(picture) = asked.picture;
            let value = u8::try_from(picture).unwrap();
            for from in 0..3 {
                if from > 0 {
                    gpu.is_asked(1, rows_of(picture, from));
                }
                assert!(gpu.asked.is_empty());
                gpu.says(1, rows_of(picture, from), Some(&[value; 8]));
            }
        }
        for (picture, thread) in threads {
            let value = u8::try_from(picture).unwrap();
            assert_eq!(thread.join().unwrap(), Some(vec![value; 24]));
        }
    });
}
