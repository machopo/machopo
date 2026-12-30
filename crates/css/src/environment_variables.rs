//! What `env()` substitutes (css-env-1; Blink's `StyleEnvironmentVariables`).

/// The value of the environment variable `name` (case-sensitive), if there
/// is one: those Chrome's root instance has on a desktop
/// (`SetDefaultEnvironmentVariables`), where nothing covers the page's
/// edges. The title bar's area and the segments of a folded screen are
/// unknown there too, so they take the fallback.
///
/// The values never change, so no style has to be computed again for them,
/// and one computed with them can be shared (`MatchedPropertiesCache`).
pub(crate) fn environment_variable(name: &str) -> Option<&'static str> {
    Some(match name {
        "safe-area-inset-top"
        | "safe-area-inset-right"
        | "safe-area-inset-bottom"
        | "safe-area-inset-left"
        | "safe-area-max-inset-top"
        | "safe-area-max-inset-right"
        | "safe-area-max-inset-bottom"
        | "safe-area-max-inset-left"
        | "keyboard-inset-top"
        | "keyboard-inset-right"
        | "keyboard-inset-bottom"
        | "keyboard-inset-left"
        | "keyboard-inset-width"
        | "keyboard-inset-height" => "0px",
        "preferred-text-scale" => "1",
        _ => return None,
    })
}
