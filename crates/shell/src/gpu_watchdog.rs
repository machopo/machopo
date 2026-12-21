//! The GPU process's watchdog as machopo's switches set it (Chromium's
//! `--gpu-watchdog-timeout-seconds` and `--disable-gpu-watchdog`): the
//! browser reads them, gives them to each GPU process on its command line
//! as Chromium's `GpuProcessHost` copies its switches to the GPU
//! process's, and the GPU process reads them back. With Viz in the
//! browser's threads they do nothing: nothing watches it there.

use std::ffi::OsString;
use std::process::Command;
use std::sync::OnceLock;
use std::time::Duration;

use viz::Watchdog;

/// How long a task of Viz's may run, in seconds.
pub const TIMEOUT_SWITCH: &str = "--gpu-watchdog-timeout-seconds";

/// No watchdog.
pub const DISABLE_SWITCH: &str = "--disable-gpu-watchdog";

/// What the browser's switches said; until they are read, the default.
static SET: OnceLock<Watchdog> = OnceLock::new();

/// The browser's switches say `watchdog`: the GPU processes it starts are
/// told. Said once, as the switches are read; a second time it is
/// already said.
pub fn set(watchdog: Watchdog) {
    if SET.set(watchdog).is_err() {
        tracing::warn!("the GPU process's watchdog was set already");
    }
}

/// `value` of [`TIMEOUT_SWITCH`]: a whole number of seconds from 1.
pub fn parse_timeout(value: &str) -> Result<Duration, String> {
    value
        .parse::<u64>()
        .ok()
        .filter(|seconds| *seconds > 0)
        .map(Duration::from_secs)
        .ok_or_else(|| {
            format!("{TIMEOUT_SWITCH} wants a whole number from 1, like 25, not {value:?}")
        })
}

/// The switches a GPU process is told `watchdog` by: none for the
/// default.
fn switches(watchdog: Watchdog) -> Option<String> {
    match watchdog {
        default if default == Watchdog::default() => None,
        Watchdog::Off => Some(DISABLE_SWITCH.to_owned()),
        Watchdog::On { timeout } => Some(format!("{TIMEOUT_SWITCH}={}", timeout.as_secs())),
    }
}

/// What the GPU process is told on its command line of its watchdog, as
/// the browser's switches said.
pub fn append_switches(command: &mut Command) {
    if let Some(switch) = switches(SET.get().copied().unwrap_or_default()) {
        command.arg(switch);
    }
}

/// The watchdog the GPU process's arguments after `--type=gpu` (up to a
/// `--`) say it has. What it doesn't know it leaves (the browser is this
/// same executable, and said the rest for the sandbox); a timeout that
/// isn't one is the default's.
pub fn from_arguments(arguments: impl IntoIterator<Item = OsString>) -> Watchdog {
    let mut watchdog = Watchdog::default();
    for argument in arguments
        .into_iter()
        .take_while(|argument| argument != "--")
    {
        if argument == DISABLE_SWITCH {
            return Watchdog::Off;
        }
        if let Some(timeout) = argument
            .to_str()
            .and_then(|argument| argument.strip_prefix(TIMEOUT_SWITCH))
            .and_then(|rest| rest.strip_prefix('='))
            .and_then(|value| parse_timeout(value).ok())
        {
            watchdog = Watchdog::On { timeout };
        }
    }
    watchdog
}

#[cfg(test)]
mod tests {
    use super::*;

    fn arguments(of: &[&str]) -> Vec<OsString> {
        of.iter().map(OsString::from).collect()
    }

    #[test]
    fn a_timeout_is_whole_seconds_from_one() {
        assert_eq!(parse_timeout("1"), Ok(Duration::from_secs(1)));
        assert_eq!(parse_timeout("25"), Ok(Duration::from_secs(25)));
        for not in ["0", "-1", "1.5", "", "ten"] {
            assert!(parse_timeout(not).is_err(), "{not:?}");
        }
    }

    #[test]
    fn the_gpu_process_reads_back_what_the_browser_tells_it() {
        let seconds = |n| Watchdog::On {
            timeout: Duration::from_secs(n),
        };
        for watchdog in [Watchdog::default(), Watchdog::Off, seconds(1), seconds(90)] {
            let told: Vec<OsString> = switches(watchdog).into_iter().map(OsString::from).collect();
            assert_eq!(from_arguments(told), watchdog);
        }
        assert_eq!(
            switches(Watchdog::default()),
            None,
            "the default is told by nothing"
        );
        assert_eq!(from_arguments(arguments(&[])), Watchdog::default());
    }

    #[test]
    fn the_gpu_process_reads_only_its_own_switches_before_a_double_dash() {
        assert_eq!(
            from_arguments(arguments(&[
                "--no-sandbox",
                "--gpu-watchdog-timeout-seconds=3"
            ])),
            Watchdog::On {
                timeout: Duration::from_secs(3)
            }
        );
        assert_eq!(
            from_arguments(arguments(&["--no-sandbox", DISABLE_SWITCH])),
            Watchdog::Off
        );
        assert_eq!(
            from_arguments(arguments(&["--", DISABLE_SWITCH])),
            Watchdog::default()
        );
        for not in [
            "--gpu-watchdog-timeout-seconds",
            "--gpu-watchdog-timeout-seconds=0",
            "--gpu-watchdog-timeout-seconds3",
        ] {
            assert_eq!(
                from_arguments(arguments(&[not])),
                Watchdog::default(),
                "{not}"
            );
        }
    }
}
