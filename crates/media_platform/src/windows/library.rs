//! Where the decoders are.

use std::ffi::c_void;
use std::ptr::null_mut;
use std::sync::OnceLock;

use windows::Win32::Foundation::HMODULE;
use windows::Win32::Media::MediaFoundation::{
    CMSH264DecoderMFT, IMFMediaBuffer, IMFMediaType, IMFSample, IMFTransform,
};
use windows::Win32::System::Com::IClassFactory;
use windows::Win32::System::LibraryLoader::{
    GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW,
};
use windows::core::{GUID, HRESULT, Interface, PCSTR, PCWSTR, s, w};

/// `CLSID_CMSAACDecMFT` (`wmcodecdsp.h`).
const AAC_DECODER: GUID = GUID::from_u128(0x32d186a7_218f_4c75_8876_dd77273a8999);

/// Any function, as `GetProcAddress` has it.
pub(super) type Found = unsafe extern "system" fn() -> isize;
/// `MFCreateMediaType` and `MFCreateSample` (`mfapi.h`).
type Create = unsafe extern "system" fn(*mut *mut c_void) -> HRESULT;
/// `MFCreateMemoryBuffer`.
type CreateBuffer = unsafe extern "system" fn(u32, *mut *mut c_void) -> HRESULT;
/// `DllGetClassObject` (`combaseapi.h`).
type GetClassObject =
    unsafe extern "system" fn(*const GUID, *const GUID, *mut *mut c_void) -> HRESULT;

/// The system's functions that are used, looked up rather than linked: an edition of Windows may
/// come without them, and what has them brings in `user32.dll`, with which no renderer
/// process starts.
pub(super) struct Library {
    create_media_type: Create,
    create_sample: Create,
    create_memory_buffer: CreateBuffer,
    /// Those of the files that have the decoders.
    aac: Option<GetClassObject>,
    h264: Option<GetClassObject>,
}

static LIBRARY: OnceLock<Option<Library>> = OnceLock::new();

/// Finds the decoders. It reads files, so it is for before the process gives up what it
/// could do that with; what is decoded after that needs nothing else. Whoever is in no
/// sandbox needn't call it.
pub fn load() {
    library();
}

/// Whether there is a decoder of AAC.
pub fn has_aac() -> bool {
    library().is_some_and(|library| library.aac.is_some())
}

/// Whether there is one of H.264.
pub fn has_h264() -> bool {
    library().is_some_and(|library| library.h264.is_some())
}

pub(super) fn library() -> Option<&'static Library> {
    LIBRARY.get_or_init(Library::open).as_ref()
}

/// The system's file of that name.
pub(super) fn dll(name: PCWSTR) -> Option<HMODULE> {
    // SAFETY: the name is a constant that ends in a 0, and it is only looked for where the
    // system has its own. It is never freed: what is found in it stays valid.
    unsafe { LoadLibraryExW(name, None, LOAD_LIBRARY_SEARCH_SYSTEM32) }.ok()
}

/// The function of that name in a module that is loaded.
pub(super) fn find(module: HMODULE, name: PCSTR) -> Option<Found> {
    // SAFETY: nothing unloads the module, and `name` is a constant that ends in a 0.
    unsafe { GetProcAddress(module, name) }
}

/// What makes the decoders that are in the system's file of that name.
fn class_object(name: PCWSTR) -> Option<GetClassObject> {
    let found = find(dll(name)?, s!("DllGetClassObject"))?;
    // SAFETY: a function of that name has this type in any file with COM's objects (W1).
    Some(unsafe { std::mem::transmute::<Found, GetClassObject>(found) })
}

/// What `call` has made, by what it says of it and where it puts it.
///
/// # Safety
///
/// If it says that all went well, what it puts there is null, or a `T` that is ours.
pub(super) unsafe fn made<T: Interface>(
    call: impl FnOnce(*mut *mut c_void) -> HRESULT,
) -> Option<T> {
    let mut made = null_mut();
    if call(&raw mut made).is_err() || made.is_null() {
        return None;
    }
    // SAFETY: as the caller says; it isn't null.
    Some(unsafe { T::from_raw(made) })
}

/// The decoder of that `class`, from the file that has it.
fn decoder(get_class_object: GetClassObject, class: &GUID) -> Option<IMFTransform> {
    // SAFETY: both ids are read during the call, and what is made is of the second one, an
    // `IClassFactory` (W1).
    let factory: IClassFactory =
        unsafe { made(|to| get_class_object(class, &IClassFactory::IID, to)) }?;
    // SAFETY: it is asked for by what it is, for no other object to have it.
    unsafe { factory.CreateInstance(None) }.ok()
}

impl Library {
    fn open() -> Option<Self> {
        // What says why a call failed asks this one, which must be there by then too.
        dll(w!("oleaut32.dll"))?;
        let foundation = dll(w!("mfplat.dll"))?;
        let media_type = find(foundation, s!("MFCreateMediaType"))?;
        let sample = find(foundation, s!("MFCreateSample"))?;
        let buffer = find(foundation, s!("MFCreateMemoryBuffer"))?;
        // SAFETY: the functions of these names have the types that the system's headers say
        // for them (W1).
        unsafe {
            Some(Self {
                create_media_type: std::mem::transmute::<Found, Create>(media_type),
                create_sample: std::mem::transmute::<Found, Create>(sample),
                create_memory_buffer: std::mem::transmute::<Found, CreateBuffer>(buffer),
                aac: class_object(w!("MSAudDecMFT.dll")),
                h264: class_object(w!("msmpeg2vdec.dll")),
            })
        }
    }

    /// A decoder of AAC, that knows nothing yet.
    pub(super) fn aac_decoder(&self) -> Option<IMFTransform> {
        decoder(self.aac?, &AAC_DECODER)
    }

    /// One of H.264.
    pub(super) fn h264_decoder(&self) -> Option<IMFTransform> {
        decoder(self.h264?, &CMSH264DecoderMFT)
    }

    pub(super) fn media_type(&self) -> Option<IMFMediaType> {
        // SAFETY: it makes such (W1).
        unsafe { made(|to| (self.create_media_type)(to)) }
    }

    /// A sample whose bytes are in a buffer of `len`, and that buffer.
    pub(super) fn sample(&self, len: u32) -> Option<(IMFSample, IMFMediaBuffer)> {
        // SAFETY: they make such (W1).
        let (sample, buffer): (IMFSample, IMFMediaBuffer) = unsafe {
            (
                made(|to| (self.create_sample)(to))?,
                made(|to| (self.create_memory_buffer)(len, to))?,
            )
        };
        // SAFETY: both are alive, and the sample keeps a reference of its own.
        unsafe { sample.AddBuffer(&buffer) }.ok()?;
        Some((sample, buffer))
    }
}
