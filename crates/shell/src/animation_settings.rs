//! Whether the user asked the system for less motion (Chromium's
//! `gfx::Animation::PrefersReducedMotion`), which says what of the browser's
//! UI is animated: macOS's Reduce motion, Windows' Animation effects, and on
//! Linux what the desktop tells its applications.

use ui::AnimationMode;

/// Reads the setting now, and hands `then` what to animate: before it
/// returns, or on Linux from another thread, as the desktop is asked and may
/// take its time.
pub fn read(then: impl FnOnce(AnimationMode) + Send + 'static) {
    #[cfg(target_os = "linux")]
    linux::read(then);
    #[cfg(not(target_os = "linux"))]
    {
        #[cfg(target_os = "macos")]
        let reduced =
            objc2_app_kit::NSWorkspace::sharedWorkspace().accessibilityDisplayShouldReduceMotion();
        #[cfg(windows)]
        let reduced = !viz_platform::windows::client_area_animation();
        #[cfg(not(any(target_os = "macos", windows)))]
        let reduced = false;
        then(mode(reduced));
    }
}

fn mode(reduced: bool) -> AnimationMode {
    if reduced {
        AnimationMode::Reduced
    } else {
        AnimationMode::Full
    }
}

#[cfg(target_os = "linux")]
mod linux {
    use std::sync::atomic::{AtomicBool, Ordering};

    use ui::AnimationMode;
    use zbus::blocking::Connection;
    use zbus::zvariant::{OwnedValue, Value};

    /// One reading at a time: a desktop that never answers keeps one thread,
    /// not one for each time it is asked.
    static READING: AtomicBool = AtomicBool::new(false);

    pub(super) fn read(then: impl FnOnce(AnimationMode) + Send + 'static) {
        if READING.swap(true, Ordering::Relaxed) {
            return;
        }
        let read = move || {
            let reduced = reduces_motion().unwrap_or_else(|error| {
                tracing::debug!(%error, "the desktop's settings can't be asked for");
                false
            });
            READING.store(false, Ordering::Relaxed);
            then(super::mode(reduced));
        };
        if let Err(error) = std::thread::Builder::new()
            .name("AnimationSettings".into())
            .spawn(read)
        {
            tracing::warn!(%error, "no thread to read the desktop's settings on");
            READING.store(false, Ordering::Relaxed);
        }
    }

    /// Asks the desktop portal, which any desktop may have, a sandboxed
    /// application too: for the setting itself, and for GNOME's, which was
    /// there before it.
    fn reduces_motion() -> zbus::Result<bool> {
        let bus = Connection::session()?;
        let read = |namespace: &str, key: &str| -> zbus::Result<OwnedValue> {
            // `Read` rather than `ReadOne`, which older portals don't have.
            bus.call_method(
                Some("org.freedesktop.portal.Desktop"),
                "/org/freedesktop/portal/desktop",
                Some("org.freedesktop.portal.Settings"),
                "Read",
                &(namespace, key),
            )?
            .body()
            .deserialize()
        };
        // Either is an error where the desktop doesn't have it.
        let reduced = read("org.freedesktop.appearance", "reduced-motion").ok();
        let animates = read("org.gnome.desktop.interface", "enable-animations").ok();
        Ok(says_reduced(reduced.as_deref(), animates.as_deref()))
    }

    /// Less motion if either says so (Chromium's `animation_linux.cc`):
    /// `reduced-motion` is 1, or `enable-animations` is false.
    fn says_reduced(reduced: Option<&Value<'_>>, animates: Option<&Value<'_>>) -> bool {
        matches!(reduced.map(inner), Some(Value::U32(1)))
            || matches!(animates.map(inner), Some(Value::Bool(false)))
    }

    /// The value in the variants around it: `Read` puts one more there than
    /// it says.
    fn inner<'a, 'v>(value: &'a Value<'v>) -> &'a Value<'v> {
        match value {
            Value::Value(value) => inner(value),
            value => value,
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn either_setting_asks_for_less_motion() {
            let variant = |value| Value::Value(Box::new(Value::Value(Box::new(value))));
            let says = |reduced: Option<u32>, animates: Option<bool>| {
                let reduced = reduced.map(|value| variant(Value::U32(value)));
                let animates = animates.map(|value| variant(Value::Bool(value)));
                says_reduced(reduced.as_ref(), animates.as_ref())
            };
            assert!(says(Some(1), None));
            assert!(says(Some(1), Some(true)));
            assert!(says(Some(0), Some(false)));
            assert!(says(None, Some(false)));
            assert!(!says(Some(0), Some(true)));
            // A value there may be one day is no preference.
            assert!(!says(Some(2), None));
            assert!(!says(None, None));
            // Not what it should be: as if it weren't there.
            assert!(!says_reduced(
                Some(&Value::Bool(true)),
                Some(&Value::U32(0))
            ));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_system_says_what_to_animate() {
        assert_eq!(mode(true), AnimationMode::Reduced);
        assert_eq!(mode(false), AnimationMode::Full);
        let (sent, answer) = crossbeam_channel::bounded(1);
        read(move |mode| sent.send(mode).unwrap());
        let mode = answer
            .recv_timeout(std::time::Duration::from_secs(30))
            .expect("the system answers");
        assert_ne!(mode, AnimationMode::Off);
    }
}
