//! Where the decoders are.

use std::ffi::CStr;
use std::ptr::NonNull;
use std::sync::OnceLock;

use objc2_audio_toolbox::{AudioComponentDescription, AudioComponentPlugInInterface};

use crate::AacKind;

/// The bundle that has the system's codecs of sound, as a file of code. Its
/// `Info.plist` has what the functions that make them are called.
const PATH: &CStr = c"/System/Library/Components/AudioCodecs.component/Contents/MacOS/AudioCodecs";

/// A function that makes an instance of a codec (`AudioComponentFactoryFunction`).
pub(super) type Factory = unsafe extern "C-unwind" fn(
    NonNull<AudioComponentDescription>,
) -> *mut AudioComponentPlugInInterface;

struct Library {
    low_complexity: Factory,
    high_efficiency: Factory,
    high_efficiency_v2: Factory,
}

static LIBRARY: OnceLock<Option<Library>> = OnceLock::new();

/// Finds the decoders. It reads a file, so it is for before the process goes into a
/// sandbox where it no longer can; what is decoded after that needs nothing else.
/// Whoever is in no sandbox needn't call it.
pub fn load() {
    library();
}

/// Whether there are decoders of AAC.
pub fn has_aac() -> bool {
    library().is_some()
}

fn library() -> Option<&'static Library> {
    LIBRARY.get_or_init(Library::open).as_ref()
}

/// What makes decoders of `kind`; none if the system has none.
pub(super) fn factory(kind: AacKind) -> Option<Factory> {
    let library = library()?;
    Some(match kind {
        AacKind::LowComplexity => library.low_complexity,
        AacKind::HighEfficiency => library.high_efficiency,
        AacKind::HighEfficiencyV2 => library.high_efficiency_v2,
    })
}

impl Library {
    fn open() -> Option<Self> {
        // SAFETY: the path is a constant, of the system's own code, which only the
        // system can change. It is never closed: what is found in it stays valid.
        let handle = unsafe { libc::dlopen(PATH.as_ptr(), libc::RTLD_LAZY | libc::RTLD_LOCAL) };
        let handle = NonNull::new(handle)?;
        let find = |name: &CStr| {
            // SAFETY: `handle` is open, `name` ends in a 0.
            let found = unsafe { libc::dlsym(handle.as_ptr(), name.as_ptr()) };
            let found = NonNull::new(found)?;
            // SAFETY: the bundle's `Info.plist` names it as a `factoryFunction` of an
            // AudioComponent, whose type is this (A1).
            Some(unsafe { std::mem::transmute::<NonNull<libc::c_void>, Factory>(found) })
        };
        Some(Self {
            low_complexity: find(c"ACMP4AACLowComplexityDecoderFactory")?,
            high_efficiency: find(c"ACMP4AACHighEfficiencyDecoderFactory")?,
            high_efficiency_v2: find(c"ACMP4AACHighEfficiencyV2DecoderFactory")?,
        })
    }
}
