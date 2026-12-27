//! The system's libavcodec, by what its versions 60 to 63 have in common.
use std::ffi::{CStr, CString, c_char, c_int, c_void};
use std::ptr;

#[repr(C)]
pub struct Packet { buf: *mut c_void, pub pts: i64, dts: i64, pub data: *mut u8, pub size: c_int }

/// What `AVFrame` starts with in all of them.
#[repr(C)]
pub struct Frame { pub data: [*mut u8; 8], pub linesize: [c_int; 8], extended: *mut c_void, pub width: c_int, pub height: c_int, samples: c_int, pub format: c_int }

macro_rules! functions {
    ($($lib:ident $name:ident: fn($($t:ty),*) $(-> $r:ty)?;)*) => {
        #[allow(non_snake_case)]
        pub struct Av { $(pub $name: unsafe extern "C" fn($($t),*) $(-> $r)?,)* pub pts_at: usize, pub major: u32 }
        impl Av {
            fn from(codec: *mut c_void, util: *mut c_void, major: u32) -> Option<Self> {
                let find = |lib: &str, name: &str| {
                    let name = CString::new(name).unwrap();
                    let at = unsafe { libc::dlsym(if lib == "c" { codec } else { util }, name.as_ptr()) };
                    (!at.is_null()).then_some(at)
                };
                Some(Self {
                    $($name: unsafe { std::mem::transmute::<*mut c_void, unsafe extern "C" fn($($t),*) $(-> $r)?>(find(stringify!($lib), stringify!($name))?) },)*
                    pts_at: 0,
                    major,
                })
            }
        }
    };
}

functions! {
    c avcodec_version: fn() -> u32;
    c avcodec_find_decoder: fn(c_int) -> *const c_void;
    c avcodec_find_decoder_by_name: fn(*const c_char) -> *const c_void;
    c avcodec_alloc_context3: fn(*const c_void) -> *mut c_void;
    c avcodec_open2: fn(*mut c_void, *const c_void, *mut *mut c_void) -> c_int;
    c avcodec_send_packet: fn(*mut c_void, *const Packet) -> c_int;
    c avcodec_receive_frame: fn(*mut c_void, *mut Frame) -> c_int;
    c avcodec_flush_buffers: fn(*mut c_void);
    c avcodec_free_context: fn(*mut *mut c_void);
    c av_packet_alloc: fn() -> *mut Packet;
    c av_new_packet: fn(*mut Packet, c_int) -> c_int;
    c av_packet_free: fn(*mut *mut Packet);
    u av_frame_alloc: fn() -> *mut Frame;
    u av_frame_free: fn(*mut *mut Frame);
    u av_opt_set_int: fn(*mut c_void, *const c_char, i64, c_int) -> c_int;
    u av_opt_set: fn(*mut c_void, *const c_char, *const c_char, c_int) -> c_int;
    u av_log_set_level: fn(c_int);
}

impl Av {
    /// The newest of the versions known that is there.
    pub fn load(versions: &[u32]) -> Result<Self, String> {
        let mut said = String::new();
        for &major in versions {
            let open = |name: String| {
                let name = CString::new(name).unwrap();
                unsafe { libc::dlopen(name.as_ptr(), libc::RTLD_NOW | libc::RTLD_LOCAL) }
            };
            let codec = open(format!("libavcodec.so.{major}"));
            if codec.is_null() {
                said += &format!("{}\n", unsafe { CStr::from_ptr(libc::dlerror()) }.to_string_lossy());
                continue;
            }
            let util = open(format!("libavutil.so.{}", major - 2));
            let mut av = Self::from(codec, util, major).ok_or("a function isn't there")?;
            assert_eq!(unsafe { (av.avcodec_version)() } >> 16, major);
            av.pts_at = av.find_pts().ok_or("AVFrame isn't as it was")?;
            return Ok(av);
        }
        Err(said)
    }

    /// Where a new frame says it has no time: the first of three (`pts`, `pkt_dts`, `best_effort_timestamp`).
    fn find_pts(&self) -> Option<usize> {
        unsafe {
            let mut frame = (self.av_frame_alloc)();
            assert_eq!(((*frame).width, (*frame).height, (*frame).format), (0, 0, -1));
            let words = frame.cast::<i64>();
            let at = (0..24).find(|at| *words.add(*at) == i64::MIN).map(|at| at * 8);
            (self.av_frame_free)(&mut frame);
            at
        }
    }
}

pub struct Decoder<'a> { av: &'a Av, context: *mut c_void, frame: *mut Frame }

impl<'a> Decoder<'a> {
    pub fn new(av: &'a Av, id: i32, name: Option<&str>, threads: u32) -> Result<Self, i32> {
        unsafe {
            let codec = match name {
                Some(name) => (av.avcodec_find_decoder_by_name)(CString::new(name).unwrap().as_ptr()),
                None => (av.avcodec_find_decoder)(id),
            };
            if codec.is_null() { return Err(0); }
            let context = (av.avcodec_alloc_context3)(codec);
            let set = |name: &CStr, value: i64| {
                let r = (av.av_opt_set_int)(context, name.as_ptr(), value, 0);
                assert!(r >= 0, "{name:?}: {r}");
            };
            set(c"threads", threads.into());
            set(c"max_pixels", 1 << 26);
            assert!((av.av_opt_set)(context, c"flags".as_ptr(), c"+unaligned".as_ptr(), 0) >= 0);
            let opened = (av.avcodec_open2)(context, codec, ptr::null_mut());
            let this = Self { av, context, frame: (av.av_frame_alloc)() };
            if opened < 0 { return Err(opened); }
            Ok(this)
        }
    }
    pub fn send(&mut self, data: &[u8], pts: i64) -> i32 {
        unsafe {
            let mut packet = (self.av.av_packet_alloc)();
            assert_eq!((self.av.av_new_packet)(packet, data.len() as c_int), 0);
            ptr::copy_nonoverlapping(data.as_ptr(), (*packet).data, data.len());
            (*packet).pts = pts;
            let sent = (self.av.avcodec_send_packet)(self.context, packet);
            (self.av.av_packet_free)(&mut packet);
            sent
        }
    }
    pub fn finish(&mut self) { unsafe { (self.av.avcodec_send_packet)(self.context, ptr::null()); } }
    pub fn flush(&mut self) { unsafe { (self.av.avcodec_flush_buffers)(self.context) } }
    pub fn receive(&mut self) -> Result<(&Frame, i64), i32> {
        unsafe {
            let got = (self.av.avcodec_receive_frame)(self.context, self.frame);
            if got < 0 { return Err(got); }
            Ok((&*self.frame, *self.frame.cast::<u8>().add(self.av.pts_at).cast::<i64>()))
        }
    }
}
impl Drop for Decoder<'_> {
    fn drop(&mut self) { unsafe { (self.av.av_frame_free)(&mut self.frame); (self.av.avcodec_free_context)(&mut self.context) } }
}
