//! The permissions the browser knows more of than a renderer does, and what
//! `navigator.permissions` says of one (the part of Chromium's
//! `blink::PermissionType` and `blink::mojom::PermissionStatus` machopo has
//! something behind).

use serde::{Deserialize, Serialize};

/// A permission whose state is the browser's to tell. The others
/// `navigator.permissions.query()` takes have nothing behind them, or an
/// answer the renderer knows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum PermissionName {
    /// A site's cookies under another top-level site: the user's to allow.
    StorageAccess,
    /// Granted, unless automation says otherwise.
    ScreenWakeLock,
    /// The user is asked each time, unless automation says otherwise.
    ClipboardRead,
    /// Granted to what the user has just done something in, unless
    /// automation says otherwise.
    ClipboardWrite,
}

impl PermissionName {
    pub const ALL: &'static [Self] = &[
        Self::StorageAccess,
        Self::ScreenWakeLock,
        Self::ClipboardRead,
        Self::ClipboardWrite,
    ];

    /// The name script and WebDriver call it by.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::StorageAccess => "storage-access",
            Self::ScreenWakeLock => "screen-wake-lock",
            Self::ClipboardRead => "clipboard-read",
            Self::ClipboardWrite => "clipboard-write",
        }
    }

    pub fn parse(name: &str) -> Option<Self> {
        Self::ALL.iter().copied().find(|own| own.as_str() == name)
    }
}

/// The Permissions specification's `PermissionState`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum PermissionState {
    Granted,
    Denied,
    Prompt,
}

impl PermissionState {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Granted => "granted",
            Self::Denied => "denied",
            Self::Prompt => "prompt",
        }
    }

    pub fn parse(state: &str) -> Option<Self> {
        [Self::Granted, Self::Denied, Self::Prompt]
            .into_iter()
            .find(|own| own.as_str() == state)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_and_states_are_read_back_as_written() {
        for &name in PermissionName::ALL {
            assert_eq!(PermissionName::parse(name.as_str()), Some(name));
        }
        assert_eq!(PermissionName::parse("geolocation"), None);
        assert_eq!(PermissionName::parse("Storage-Access"), None);
        for state in ["granted", "denied", "prompt"] {
            assert_eq!(
                PermissionState::parse(state).map(PermissionState::as_str),
                Some(state)
            );
        }
        assert_eq!(PermissionState::parse("default"), None);
    }
}
