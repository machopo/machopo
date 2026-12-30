//! Whether the user wants the system's applications to animate what they
//! show.

use windows::Win32::UI::WindowsAndMessaging::{
    SPI_GETCLIENTAREAANIMATION, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS, SystemParametersInfoW,
};
use windows::core::BOOL;

/// Settings' Animation effects (Chromium's
/// `gfx::Animation::ShouldRenderRichAnimationImpl`); on where the system
/// doesn't say.
pub fn client_area_animation() -> bool {
    let mut enabled = BOOL(1);
    // SAFETY: this action writes one `BOOL`, to `enabled`, which outlives
    // the call, and changes nothing of the system's.
    let read = unsafe {
        SystemParametersInfoW(
            SPI_GETCLIENTAREAANIMATION,
            0,
            Some((&raw mut enabled).cast()),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        )
    };
    read.is_err() || enabled.as_bool()
}
