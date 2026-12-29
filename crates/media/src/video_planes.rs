//! The pixels of a picture that is in memory, wherever its decoder left them.

#[cfg(windows)]
use gfx::Rect;

/// A picture as its decoder left it in memory.
pub struct PictureInMemory(Memory);

enum Memory {
    Ffmpeg(media_ffmpeg::VideoFrame),
    /// All that is coded, of which this is seen.
    #[cfg(windows)]
    Platform(media_platform::VideoFrame, Rect),
    #[cfg(target_os = "linux")]
    SystemFfmpeg(media_ffmpeg::SystemVideoFrame),
}

/// A plane of a picture: a byte for each pixel, or for each two by two of them in the color
/// planes (whose sides are rounded up).
#[derive(Clone, Copy)]
pub struct VideoPlane<'a>(Plane<'a>);

#[derive(Clone, Copy)]
enum Plane<'a> {
    Ffmpeg(media_ffmpeg::VideoPlane<'a>),
    /// The rows, with nothing between them, and how many bytes each has.
    Packed(&'a [u8], usize),
    #[cfg(windows)]
    Cropped(Cropped<'a>),
}

/// Of rows of `stride` bytes, one after the other, what is seen: `width` bytes of each, from
/// `left` on.
#[cfg(windows)]
#[derive(Clone, Copy)]
struct Cropped<'a> {
    /// Those that are seen, and no others.
    rows: &'a [u8],
    stride: usize,
    left: usize,
    width: usize,
}

#[cfg(windows)]
impl<'a> Cropped<'a> {
    /// What is seen of `plane`, whose rows are `stride` pixels long: the `visible` ones, each
    /// two by two of which have one byte if it `is_halved`. None if there are no such ones.
    fn new(plane: &'a [u8], stride: u32, visible: Rect, is_halved: bool) -> Option<Self> {
        let first = |at: i32| u32::try_from(at).ok().map(|at| at >> u32::from(is_halved));
        let many = |count: u32| if is_halved { count.div_ceil(2) } else { count };
        let bytes = |count: u32| usize::try_from(count).ok();
        let stride = bytes(many(stride))?;
        let (left, width) = (bytes(first(visible.x)?)?, bytes(many(visible.width))?);
        let (top, height) = (bytes(first(visible.y)?)?, bytes(many(visible.height))?);
        if width == 0 || left.checked_add(width)? > stride {
            return None;
        }
        let rows = plane.get(top.checked_mul(stride)?..)?;
        Some(Self {
            rows: rows.get(..height.checked_mul(stride)?)?,
            stride,
            left,
            width,
        })
    }

    fn row(&self, at: usize) -> Option<&'a [u8]> {
        let row = self.rows.chunks_exact(self.stride).nth(at)?;
        row.get(self.left..)?.get(..self.width)
    }
}

impl PictureInMemory {
    pub(crate) fn of_ffmpeg(frame: media_ffmpeg::VideoFrame) -> Self {
        Self(Memory::Ffmpeg(frame))
    }

    #[cfg(target_os = "linux")]
    pub(crate) fn of_system_ffmpeg(frame: media_ffmpeg::SystemVideoFrame) -> Self {
        Self(Memory::SystemFfmpeg(frame))
    }

    /// The pixels of `frame` that are `visible`. None if it doesn't have them all.
    #[cfg(windows)]
    pub(crate) fn of_platform(frame: media_platform::VideoFrame, visible: Rect) -> Option<Self> {
        cropped(&frame, visible)?;
        Some(Self(Memory::Platform(frame, visible)))
    }

    /// Its brightness and its two colors.
    pub(crate) fn planes(&self) -> [VideoPlane<'_>; 3] {
        match &self.0 {
            Memory::Ffmpeg(frame) => {
                [frame.y(), frame.u(), frame.v()].map(|plane| VideoPlane(Plane::Ffmpeg(plane)))
            }
            #[cfg(target_os = "linux")]
            Memory::SystemFfmpeg(frame) => {
                frame.planes().map(|plane| VideoPlane(Plane::Ffmpeg(plane)))
            }
            #[cfg(windows)]
            Memory::Platform(frame, visible) => cropped(frame, *visible)
                .expect("it had them as it was made")
                .map(|plane| VideoPlane(Plane::Cropped(plane))),
        }
    }
}

/// What is `visible` of its three planes.
#[cfg(windows)]
fn cropped(frame: &media_platform::VideoFrame, visible: Rect) -> Option<[Cropped<'_>; 3]> {
    let [y, u, v] = frame.planes();
    Some([
        Cropped::new(y, frame.width(), visible, false)?,
        Cropped::new(u, frame.width(), visible, true)?,
        Cropped::new(v, frame.width(), visible, true)?,
    ])
}

impl<'a> VideoPlane<'a> {
    /// Rows of `width` bytes, of which there are some, with nothing between them.
    pub(crate) fn packed(rows: &'a [u8], width: usize) -> Self {
        Self(Plane::Packed(rows, width))
    }

    /// Bytes in a row.
    pub fn width(&self) -> usize {
        match &self.0 {
            Plane::Ffmpeg(plane) => plane.width(),
            Plane::Packed(_, width) => *width,
            #[cfg(windows)]
            Plane::Cropped(plane) => plane.width,
        }
    }

    /// How many rows.
    pub fn height(&self) -> usize {
        match &self.0 {
            Plane::Ffmpeg(plane) => plane.height(),
            Plane::Packed(rows, width) => rows.chunks_exact(*width).len(),
            #[cfg(windows)]
            Plane::Cropped(plane) => plane.rows.chunks_exact(plane.stride).len(),
        }
    }

    /// The row `at` from the top, `None` past the last.
    pub fn row(&self, at: usize) -> Option<&'a [u8]> {
        match &self.0 {
            Plane::Ffmpeg(plane) => plane.row(at),
            Plane::Packed(rows, width) => rows.chunks_exact(*width).nth(at),
            #[cfg(windows)]
            Plane::Cropped(plane) => plane.row(at),
        }
    }

    /// The rows from the top.
    pub fn rows(self) -> impl Iterator<Item = &'a [u8]> {
        (0..self.height()).filter_map(move |at| self.row(at))
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    /// Of 4 by 6 pixels, each a byte that is its place.
    fn seen(visible: Rect, is_halved: bool) -> Option<Vec<Vec<u8>>> {
        let plane: Vec<u8> = (0..if is_halved { 6 } else { 24 }).collect();
        let plane = Cropped::new(&plane, 4, visible, is_halved)?;
        let plane = VideoPlane(Plane::Cropped(plane));
        let rows: Vec<_> = plane.rows().map(<[u8]>::to_vec).collect();
        assert_eq!(rows.len(), plane.height());
        assert!(rows.iter().all(|row| row.len() == plane.width()));
        assert_eq!(plane.row(rows.len()), None);
        Some(rows)
    }

    #[test]
    fn only_what_is_seen_is_there() {
        let all = Rect::new(0, 0, 4, 6);
        assert_eq!(seen(all, false).unwrap().concat(), Vec::from_iter(0..24));
        assert_eq!(seen(all, true).unwrap().concat(), [0, 1, 2, 3, 4, 5]);
        let some = Rect::new(2, 2, 2, 3);
        let expected = [[10, 11], [14, 15], [18, 19]];
        assert_eq!(seen(some, false).unwrap(), expected);
        assert_eq!(seen(some, true).unwrap(), [[3], [5]]);
        // Those without colors may be cropped by one pixel.
        let odd = Rect::new(1, 1, 3, 1);
        assert_eq!(seen(odd, false).unwrap(), [[5, 6, 7]]);
        assert_eq!(seen(odd, true).unwrap(), [[0, 1]]);
    }

    #[test]
    fn what_isnt_there_isnt_seen() {
        for none in [
            Rect::new(0, 0, 0, 6),
            Rect::new(1, 0, 4, 6),
            Rect::new(0, 1, 4, 6),
            Rect::new(0, 7, 4, 1),
            Rect::new(-1, 0, 4, 6),
            Rect::new(0, -1, 4, 6),
        ] {
            assert_eq!(seen(none, false), None, "{none:?}");
        }
        assert_eq!(seen(Rect::new(2, 0, 4, 6), true), None);
    }
}
