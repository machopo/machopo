//! The GPU process's sandbox (Chromium's `sandbox/policy`, the GPU
//! process's: `gpu.sb` on macOS): what Viz still needs of the operating
//! system once it draws what renderers send it. The mechanism is
//! `sunaba`'s; this is machopo's list.
//!
//! The GPU process enters first thing, before it takes its channel or
//! makes its device: everything the device needs, from loading the
//! driver on, is then allowed by the list (Chromium's macOS GPU process
//! enters before `GpuMain` too). Only macOS has one; elsewhere [`enter`]
//! does nothing.

use std::ffi::OsString;
use std::process::Command;

use crate::renderer_sandbox;

/// What tells the executable to test the GPU process's sandbox from
/// inside (its first argument, as `--type=gpu` is): it enters as the GPU
/// process would, then tries the one thing named after `--` and says what
/// came of it (`sunaba`'s probe).
pub const PROBE_SWITCH: &str = "--type=gpu-sandbox-probe";

/// Whether this build puts the GPU process in a sandbox at all.
pub const SUPPORTED: bool = cfg!(target_os = "macos");

/// Whether the GPU process is started with only the variables of the
/// browser's environment that [`passes_to_gpu`] lets through. Where it
/// isn't (a platform whose list hasn't been measured on it), it inherits
/// the browser's whole environment.
pub const LIMITS_ENVIRONMENT: bool = cfg!(target_os = "macos");

/// The variables the GPU process is given by what their names start with,
/// on top of a renderer's: the switches of the graphics stack it runs,
/// which only it reads (to debug or tune it, none is set otherwise):
/// Metal's (its validation, its HUD, its shader cache), the Apple GPU
/// driver's and its shader compiler's, and Core Animation's (the layer it
/// draws a window into is one).
const GPU_PREFIXES: &[&str] = &["MTL_", "METAL_", "AGX_", "AGC_", "CA_"];

/// Whether the variable `name` of the browser's environment is given to
/// the GPU process: what a renderer is given (none of it is a secret),
/// and the graphics stack's switches.
pub fn passes_to_gpu(name: &std::ffi::OsStr) -> bool {
    renderer_sandbox::passes_to_renderer(name)
        || name
            .to_str()
            .is_some_and(|name| GPU_PREFIXES.iter().any(|prefix| name.starts_with(prefix)))
}

/// Starts `command` (the GPU process's) with only what of this process's
/// environment the GPU process is given, where it is limited: the rest
/// (tokens, keys, sockets' paths) would be in its memory, which no
/// sandbox keeps it from, and it handles what renderers send it. What is
/// set on `command` after this (the channel's variable) goes too.
pub fn limit_environment(command: &mut Command) {
    if !LIMITS_ENVIRONMENT {
        return;
    }
    command.env_clear();
    command.envs(
        std::env::vars_os()
            .filter(|(name, _)| passes_to_gpu(name))
            .collect::<Vec<_>>(),
    );
}

/// What the GPU process is told on its command line, after `--type=gpu`:
/// only what it has to know before it enters its sandbox, the browser's
/// `--no-sandbox`.
pub fn append_switches(command: &mut Command) {
    if renderer_sandbox::disabled() {
        command.arg(renderer_sandbox::NO_SANDBOX_SWITCH);
    }
}

/// Whether the GPU process's arguments after `--type=gpu` (up to a `--`)
/// say it isn't to enter a sandbox. What it doesn't know it leaves: the
/// browser is this same executable.
fn no_sandbox(arguments: impl IntoIterator<Item = OsString>) -> bool {
    arguments
        .into_iter()
        .take_while(|argument| argument != "--")
        .any(|argument| argument == renderer_sandbox::NO_SANDBOX_SWITCH)
}

/// The GPU process enters its sandbox, unless its arguments after
/// `--type=gpu` say not to. Called first thing, before the process has a
/// second thread, as a renderer's is.
///
/// An error is why the process isn't in a sandbox, and it is not to go on.
pub fn enter(arguments: impl IntoIterator<Item = OsString>) -> Result<(), String> {
    if no_sandbox(arguments) || !SUPPORTED {
        return Ok(());
    }
    #[cfg(target_os = "macos")]
    {
        let browser = std::os::unix::process::parent_id();
        sunaba::macos::enter(&macos::profile(browser)).map_err(|error| error.to_string())?;
    }
    Ok(())
}

/// The executable as [`PROBE_SWITCH`] has it: `arguments` are the GPU
/// process's switches, `--`, and the attempt. Exits with 2 where there is
/// no sandbox to test.
pub fn probe(arguments: impl IntoIterator<Item = OsString>) -> ! {
    let arguments: Vec<OsString> = arguments.into_iter().collect();
    let no_sandbox = no_sandbox(arguments.iter().cloned());
    let attempt = arguments
        .iter()
        .skip_while(|argument| *argument != "--")
        .skip(1)
        .map(|argument| argument.to_string_lossy().into_owned());
    #[cfg(target_os = "macos")]
    match enter(arguments.iter().cloned()) {
        Ok(()) if !no_sandbox => sunaba::macos::probe::attempt_and_exit(attempt),
        Ok(()) => eprintln!(
            "machopo: {}: there is no sandbox to probe",
            renderer_sandbox::NO_SANDBOX_SWITCH
        ),
        Err(error) => eprintln!("machopo: the sandbox wasn't entered: {error}"),
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (no_sandbox, attempt);
        eprintln!("machopo: this build has no GPU process sandbox to probe");
    }
    std::process::exit(2);
}

#[cfg(target_os = "macos")]
pub mod macos {
    use sunaba::macos::Profile;

    /// The GPU process's profile (Chromium's `sandbox/policy/mac`:
    /// `common.sb` and `gpu.sb`). Nothing is allowed but what is named
    /// here: what the GPU process was seen to do on an Apple GPU, drawing
    /// for a window and without one, where Chromium's GPU process is
    /// allowed it too (written as Chromium writes it); and what Chromium
    /// allows other Macs' GPUs, which this one has none of. What it was
    /// seen to try that Chromium doesn't allow it is refused, and it
    /// draws without: the boot's arguments (`kern.bootargs`) and whether
    /// the machine is shutting down, the analytics and privacy services,
    /// the unified log's settings, and handing the compiler service a
    /// sandbox extension to the executable's directory. Its own files
    /// are opened before it enters: the trace's.
    const SOURCE: &str = r#"(version 1)
(deny default)
; What `(deny default)` leaves allowed and the GPU process does without.
; Not what IOKit says of a service: Metal reads the GPU's properties.
(deny process-info* nvram*)
(deny distributed-notification-post)

; Of itself: its threads' names, and what Metal asks of the process.
(allow process-info-setcontrol process-info-pidinfo process-info-rusage (target self))

; Its end of the channel waits at its browser's rendezvous server.
(allow mach-lookup
  (global-name (string-append "org.machopo.MachPortRendezvousServer." (param "BROWSER_PID"))))

; What it draws for a window is a layer of Core Animation's render
; server (a `CAContext`), on a connection to the window server.
(allow mach-lookup
  (global-name "com.apple.CARenderServer")
  (global-name "com.apple.windowserver.active"))

; Metal compiles a shader that isn't in its cache in a service of its own.
(allow mach-lookup (xpc-service-name "com.apple.MTLCompilerService"))

; The user's record (CoreFoundation finds the home directory by it), the
; user's directories made where they are missing, and Launch Services,
; which CoreFoundation asks of the main bundle.
(allow mach-lookup
  (global-name "com.apple.system.opendirectoryd.libinfo")
  (global-name "com.apple.bsd.dirhelper")
  (global-name "com.apple.CoreServices.coreservicesd")
  (global-name "com.apple.coreservices.launchservicesd"))

; The GPU (`IOAccelerator`, the family of every GPU's driver) and the
; surfaces it draws into.
(allow iokit-open
  (iokit-connection "IOAccelerator")
  (iokit-user-client-class "IOSurfaceRootUserClient"))

; Other Macs' GPUs: Intel's, AMD's, and a Mac with two it switches
; between. What Chromium allows them; not seen here (an Apple GPU opens
; none of these).
(allow iokit-open
  (iokit-user-client-class "AGPMClient")
  (iokit-user-client-class "AppleGraphicsControlClient")
  (iokit-user-client-class "AppleGraphicsPolicyClient")
  (iokit-user-client-class "AppleIntelMEUserClient")
  (iokit-user-client-class "AppleMGPUPowerControlClient")
  (iokit-user-client-class "AppleSNBFBUserClient")
  (iokit-user-client-class "IOAccelerationUserClient")
  (iokit-user-client-class "IOFramebufferSharedUserClient"))

; Any path's metadata: what `realpath` and the volume a path is on take.
(allow file-read-metadata (subpath "/"))

; CoreFoundation's main bundle, which IOSurface asks for as it connects:
; a program outside an app bundle's is the executable's directory. The
; directory's names and the executable, not the other files in it.
(when (string? (param "EXECUTABLE_PATH"))
  (allow file-read*
    (literal (param "EXECUTABLE_PATH"))
    (literal (param "BUNDLE_PATH"))))

; The GPU's driver (Metal's bundle for it) and the frameworks Metal loads
; from disk (its compiler).
(allow file-read*
  (subpath "/System/Library/Extensions")
  (subpath "/System/Library/PrivateFrameworks"))

; The system's version.
(allow file-read*
  (subpath "/System/Library/CoreServices/SystemVersion.bundle"))
(allow file-read-data
  (literal "/System/Library/CoreServices/SystemVersion.plist"))

; The global preferences, which CoreFoundation reads itself: it reaches
; no preferences service.
(allow file-read-data (literal "/Library/Preferences/.GlobalPreferences.plist"))
(when (string? (param "HOME"))
  (allow file-read-data
    (literal (string-append (param "HOME") "/Library/Preferences/.GlobalPreferences.plist"))
    (literal (string-append (param "HOME") "/Library/Preferences/.GlobalPreferences_m.plist"))
    (prefix (string-append (param "HOME") "/Library/Preferences/ByHost/.GlobalPreferences"))))

; ICU's data and the time zone, which CoreFoundation reads.
(allow file-read-data (subpath "/usr/share/icu"))
(allow file-read* (subpath "/private/var/db/timezone"))

(allow sysctl-read
  (sysctl-name "hw.memsize")
  (sysctl-name "kern.hv_vmm_present")
  (sysctl-name "kern.osproductversion")
  (sysctl-name-prefix "hw.perflevel"))

; Metal's shader cache, in `dir`: its directories, and its files (only
; regular ones, by the names Metal gives them). Chromium's
; `allow-metal-shader-cache-in`.
(define (allow-metal-shader-cache-in dir)
  (allow file-read* file-write-create
    (require-all
      (vnode-type DIRECTORY)
      (require-any
        (literal dir)
        (subpath (string-append dir "/com.apple.gpuarchiver"))
        (subpath (string-append dir "/com.apple.metalfe"))
        (subpath (string-append dir "/com.apple.metal")))))
  (allow file-read*
    file-write-data
    file-write-create
    file-write-unlink
    file-write-xattr
    (require-all
      (vnode-type REGULAR-FILE)
      (require-any
        (literal (string-append dir "/com.apple.metalfe/modules.timestamp"))
        (regex (string-append
          "^" (regex-quote dir) #"/com\.apple\.metal/[^/]+/"
          #"(functions|libraries)[0-9]*\.(data|list)(\.tmp)?$"))))))

; A program outside an app bundle has its shader cache in the user's
; cache directory itself, shared with every other such program's.
(when (string? (param "DARWIN_USER_CACHE_DIR"))
  (allow-metal-shader-cache-in (param "DARWIN_USER_CACHE_DIR")))
"#;

    /// The profile of the GPU process started by the process `browser`,
    /// by what this process is and whose it is: its executable, the
    /// user's home and the user's cache directory, as the sandbox knows
    /// them (each link followed). One that can't be had is left out, and
    /// what it would allow isn't.
    pub fn profile(browser: u32) -> Profile {
        let mut profile = Profile::new(SOURCE);
        profile.parameter("BROWSER_PID", browser.to_string());
        let canonical = |path: Option<std::path::PathBuf>| {
            path.and_then(|path| std::fs::canonicalize(path).ok())
                .and_then(|path| path.into_os_string().into_string().ok())
        };
        if let Some(executable) = canonical(std::env::current_exe().ok())
            && let Some(bundle) = std::path::Path::new(&executable)
                .parent()
                .and_then(std::path::Path::to_str)
        {
            profile.parameter("BUNDLE_PATH", bundle);
            profile.parameter("EXECUTABLE_PATH", executable);
        }
        if let Some(home) = canonical(std::env::home_dir()) {
            profile.parameter("HOME", home);
        }
        if let Some(cache) = canonical(viz_platform::macos::darwin_user_cache_dir()) {
            profile.parameter("DARWIN_USER_CACHE_DIR", cache);
        }
        profile
    }
}

#[cfg(test)]
mod tests {
    use std::ffi::OsStr;

    use super::*;

    #[test]
    fn the_gpu_process_is_given_a_renderers_variables_and_the_graphics_stacks() {
        for name in [
            "MTL_DEBUG_LAYER",
            "MTL_SHADER_VALIDATION",
            "METAL_DEVICE_WRAPPER_TYPE",
            "AGX_DISABLE_CONSERVATIVE_DEPTH",
            "AGC_RTV",
            "CA_DEBUG_TRANSACTIONS",
            "RUST_LOG",
            "MACHOPO_TRACE",
            "LANG",
        ] {
            assert!(passes_to_gpu(OsStr::new(name)), "{name}");
        }
        for name in [
            "HOME",
            "PATH",
            "SSH_AUTH_SOCK",
            "SOME_API_TOKEN",
            "MTL",
            "XMTL_HUD",
            "CAT",
            "FRAMEPACING_PER_DRAWABLE_SIGNPOSTS",
        ] {
            assert!(!passes_to_gpu(OsStr::new(name)), "{name}");
        }
    }

    #[test]
    fn no_sandbox_is_a_switch_before_the_attempt() {
        let arguments = |words: &[&str]| words.iter().map(OsString::from).collect::<Vec<_>>();
        assert!(!no_sandbox(arguments(&[])));
        assert!(no_sandbox(arguments(&["--no-sandbox"])));
        assert!(no_sandbox(arguments(&[
            "--other",
            "--no-sandbox",
            "--",
            "x"
        ])));
        assert!(!no_sandbox(arguments(&["--", "--no-sandbox"])));
    }
}
