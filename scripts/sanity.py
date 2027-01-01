#!/usr/bin/env python3
"""Quick checks of the repo's rules, that read the sources and build nothing.

    python scripts/sanity.py unsafe    # `unsafe` stays in `bindings`, `ipc` and `gc`
    python scripts/sanity.py deps      # V8 stays in `bindings` and `dom_js` (and `gc_bench`)
    python scripts/sanity.py spans     # machopo's spans are `trace_event`'s, none made when the trace is off
    python scripts/sanity.py boundary  # the renderer stays behind the process boundary (docs/architecture.md)
    python scripts/sanity.py tests     # each crate's integration tests are one binary, `tests/it/`
    python scripts/sanity.py numerics  # integer arithmetic and casts say what overflow does
    python scripts/sanity.py docs      # the mechanical rules of docs/README.md
    python scripts/sanity.py tla       # each TLA+ model was read against the Rust it describes as it is

None takes arguments but `tla --update`; each prints what breaks its rule,
file and line, and what to do. Each command's rules are below,
and in `sanity.py <command> -h`. The tools around the build are in `ci.py`,
the test runs `cargo test` leaves out in `test.py`.

Standard library only. Every command exits non-zero on failure.
"""

from __future__ import annotations

import argparse
import hashlib
import inspect
import os
import re
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent

# --- unsafe -----------------------------------------------------------------

# Where `#![allow(unsafe_code)]` may appear. The workspace denies
# `unsafe_code`; only `bindings` (V8 FFI), `ipc` (shared memory mapped
# into two processes, and the Windows FFI), `viz_platform` (platform
# window compositing and display VSync FFI), `media_ffmpeg` (FFmpeg),
# `media_platform` (the system's decoders), `gl_angle` (ANGLE) and `allocator`
# (the `#[global_allocator]`) opt back in, at their crate roots, plus their
# integration tests. The DOM's GC heap is elise's and the process's sandbox
# sunaba's (crates.io releases), under their own rules.
UNSAFE_ALLOWED = [
    "crates/bindings/src/lib.rs",
    "crates/ipc/src/lib.rs",
    "crates/viz_platform/src/lib.rs",
    "crates/media_ffmpeg/src/lib.rs",
    "crates/media_platform/src/lib.rs",
    "crates/gl_angle/src/lib.rs",
    "crates/allocator/src/lib.rs",
    "crates/bindings/tests/",
    "crates/ipc/tests/",
    "crates/viz_platform/tests/",
    "crates/gl_angle/tests/",
]

ALLOW_UNSAFE = re.compile(r"#!?\[\s*(?:allow|expect)\s*\([^\]]*\bunsafe_code\b", re.S)


def cmd_unsafe(args: argparse.Namespace) -> int:
    """`unsafe` stays in `bindings`, `ipc`, `viz_platform`, `media_ffmpeg`,
    `media_platform`, `gl_angle` and `allocator`: the workspace denies it, every crate inherits the workspace lints, and only the allowed files opt out.
    The files that may allow `unsafe_code` are `UNSAFE_ALLOWED` in this
    script: those crates' roots and their integration tests."""
    problems = []

    workspace = (ROOT / "Cargo.toml").read_text(encoding="utf-8")
    lints = re.search(r"^\[workspace\.lints\.rust\]\n(.*?)(?=^\[|\Z)", workspace, re.M | re.S)
    if not lints or not re.search(r'^unsafe_code\s*=\s*"(deny|forbid)"', lints.group(1), re.M):
        problems.append('Cargo.toml: [workspace.lints.rust] must set unsafe_code = "deny"')

    for manifest in sorted((ROOT / "crates").glob("*/Cargo.toml")):
        text = manifest.read_text(encoding="utf-8")
        if not re.search(r"^\[lints\]\s*\nworkspace\s*=\s*true", text, re.M):
            rel = manifest.relative_to(ROOT).as_posix()
            problems.append(f"{rel}: must inherit the workspace lints ([lints] workspace = true)")

    for path in sorted((ROOT / "crates").rglob("*.rs")):
        rel = path.relative_to(ROOT).as_posix()
        if "/target/" in f"/{rel}":
            continue
        text = path.read_text(encoding="utf-8")
        for match in ALLOW_UNSAFE.finditer(text):
            if not any(rel == a or (a.endswith("/") and rel.startswith(a)) for a in UNSAFE_ALLOWED):
                line = text.count("\n", 0, match.start()) + 1
                problems.append(f"{rel}:{line}: allows unsafe_code outside bindings / ipc / viz_platform / media_ffmpeg / media_platform / gl_angle / allocator")

    for problem in problems:
        print(problem)
    if problems:
        return 1
    print("unsafe is confined to bindings, ipc, viz_platform, media_ffmpeg, media_platform, gl_angle and allocator")
    return 0


# --- deps -------------------------------------------------------------------

# The crates that may name V8: `bindings` (V8 itself), `dom_js` (the
# JS front end) and `gc_bench`, the GC benchmarks, which run their
# patterns on V8's heap too and are no part of `machopo`. Every other crate is
# engine-neutral, `dom_api` above all, so that another engine can
# share it.
V8_CRATES = {"bindings", "dom_js", "gc_bench"}
# Where an engine is picked (`ScriptEngineFactory`): these may depend on
# `dom_js` for `V8Engine`, in the sections given, and on nothing
# else of V8's. The renderer itself only sees `dom_api::ScriptEngine`.
ENGINE_PICKERS = {
    "shell": {"dependencies"},
    "browser": {"dev-dependencies"},
}
V8_DEPENDENCIES = {"v8", "bindings", "dom_js"}
# wasmtime stays in the DOM's wasm side (`dom_wasm`).
WASMTIME_CRATES = {"dom_wasm"}
WASMTIME_DEPENDENCIES = {"wasmtime", "wasmtime-wasi"}
# The UI's sentences are formatted in `l10n`: the others call its functions.
# The formatter is new, and its API still moves.
MESSAGE_FORMAT_CRATES = {"l10n"}
MESSAGE_FORMAT_DEPENDENCIES = {"message-format", "message-format-resource-toml"}
# `l10n` is for the browser and the renderers both, so it has nothing of either's.
L10N_DEPENDENCIES = {"message-format", "serde", "tracing"}
# `ui`, machopo's own UI framework, knows nothing of the browser, so that it
# can be used on its own: its [dependencies] are only these. Another one is
# a decision of its own, with why, where the crate's design is recorded.
UI_DEPENDENCIES = {"base", "gfx", "compositor_paint", "text", "taffy"}
# `media_ffmpeg` only decodes: it knows no container, page or screen, and its
# `unsafe` is read without the rest of machopo. `windows` is for the device that it
# has the GPU decode on, `libc` for what it tells the platform's `malloc`.
MEDIA_FFMPEG_DEPENDENCIES = {"base", "libc", "windows"}
# So does `media_platform`, with the system's decoders: what it depends on are the
# system's interfaces.
MEDIA_PLATFORM_DEPENDENCIES = {"libc", "objc2-audio-toolbox", "objc2-core-audio-types", "windows"}
# `gl_angle` only draws, and nothing but ANGLE is behind its `unsafe`. These have the types
# of a texture and an event of Metal's, or of Direct3D 11's, which others make and it hands
# to ANGLE.
GL_ANGLE_DEPENDENCIES = {"objc2", "objc2-metal", "windows"}
# Every block of Rust's in machopo goes through `allocator`, so its `unsafe` is read
# with nothing but mimalloc and the system behind it and the ledger's sums (`base`)
# beside it.
ALLOCATOR_DEPENDENCIES = {"base", "libc", "libmimalloc-sys", "mach2", "mimalloc", "windows-sys"}
# The crates whose [dependencies] are only these.
ONLY_DEPENDENCIES = {
    "l10n": L10N_DEPENDENCIES,
    "ui": UI_DEPENDENCIES,
    "media_ffmpeg": MEDIA_FFMPEG_DEPENDENCIES,
    "media_platform": MEDIA_PLATFORM_DEPENDENCIES,
    "gl_angle": GL_ANGLE_DEPENDENCIES,
    "allocator": ALLOCATOR_DEPENDENCIES,
}
# `viz_platform` isolates OS presentation and display VSync FFI behind
# `raw-window-handle` so `viz`/`shell`/`browser` stay safe and `viz_platform`
# never couples to `winit` or higher browser/renderer layers.
VIZ_PLATFORM_FORBIDDEN = {
    "winit", "browser", "renderer", "dom", "dom_api", "dom_js", "dom_wasm",
    "shell", "ui", "viz",
}
DEPENDENCY_SECTION = re.compile(r"^\[(?:target\.[^\]]+\.)?((?:dev-|build-)?dependencies)\]\s*$")

def dependencies(manifest: Path) -> list[tuple[str, str]]:
    """What a Cargo.toml depends on: (name, section) for every dependency
    section (`dependencies`, `dev-dependencies`, `build-dependencies`)."""
    found, section = [], None
    for line in manifest.read_text(encoding="utf-8").splitlines():
        if line.startswith("["):
            m = DEPENDENCY_SECTION.match(line)
            section = m.group(1) if m else None
        elif section and (m := re.match(r"([A-Za-z0-9_-]+)\s*[=.]", line)):
            found.append((m.group(1), section))
    return found


def code_lines(path: Path):
    """`path`'s lines with `//` comments (doc comments included) removed."""
    for number, line in enumerate(path.read_text(encoding="utf-8").splitlines(), 1):
        yield number, line.split("//", 1)[0]


# What `ipc`'s core (`crates/ipc/src/core/`) must not name: a crate that
# makes system calls, the parts of std that do, FFI, or `unsafe` FFI's
# declarations. It is given bytes and handles and knows no platform, which
# is what lets all of it run under Miri and a fuzzer.
IPC_CORE = ROOT / "crates" / "ipc" / "src" / "core"
IPC_CORE_FORBIDDEN = re.compile(
    r"\b(?:rustix|libc|mach2|windows_sys|tokio)\b|\bstd::(?:fs|net|os|process|env)\b|\bextern\s+\"|\bcfg\s*\(\s*(?:unix|windows|target_os)"
)


def ipc_core_problems(root: Path = IPC_CORE) -> list[str]:
    problems = []
    if not root.is_dir():
        return [f"{root.relative_to(ROOT).as_posix()}: ipc's core isn't there"]
    for path in sorted(root.rglob("*.rs")):
        for number, line in code_lines(path):
            if m := IPC_CORE_FORBIDDEN.search(line):
                problems.append(f"{path.relative_to(ROOT).as_posix()}:{number}: `{m.group(0)}` in ipc's core, which makes no system call and knows no platform")
    return problems


def cmd_deps(args: argparse.Namespace) -> int:
    """V8 stays in `bindings` and `dom_js` (and `gc_bench`): other
    crates don't depend on V8. wasmtime likewise stays in `dom_wasm`, and
    `message-format` in `l10n`.
    `dom_js` has one front end (`front_problems`).
    The crates that pick an engine may depend on `dom_js`
    (`ENGINE_PICKERS` in this script). `ui` depends only on
    `UI_DEPENDENCIES`, `l10n` on `L10N_DEPENDENCIES`, `media_ffmpeg` on `MEDIA_FFMPEG_DEPENDENCIES`,
    `media_platform` on `MEDIA_PLATFORM_DEPENDENCIES`, `gl_angle` on
    `GL_ANGLE_DEPENDENCIES`, `allocator` on `ALLOCATOR_DEPENDENCIES`. `ipc`'s core names nothing that makes a system
    call or tells platforms apart (`IPC_CORE_FORBIDDEN`)."""
    problems = []
    for manifest in sorted((ROOT / "crates").glob("*/Cargo.toml")):
        crate = manifest.parent.name
        if (only := ONLY_DEPENDENCIES.get(crate)) is not None:
            for name, section in sorted(set(dependencies(manifest))):
                if section == "dependencies" and name not in only:
                    problems.append(f"crates/{crate}/Cargo.toml: `{name}` in [{section}], but {crate} depends only on {', '.join(sorted(only))}")
        if crate == "viz_platform":
            for name, section in sorted(set(dependencies(manifest))):
                if name in VIZ_PLATFORM_FORBIDDEN:
                    problems.append(f"crates/viz_platform/Cargo.toml: `{name}` in [{section}], but viz_platform must not depend on winit or higher browser/renderer crates")
        if crate not in MESSAGE_FORMAT_CRATES:
            for name, section in sorted(set(dependencies(manifest))):
                if name in MESSAGE_FORMAT_DEPENDENCIES:
                    problems.append(f"crates/{crate}/Cargo.toml: `{name}` in [{section}], but message-format stays in {', '.join(sorted(MESSAGE_FORMAT_CRATES))}")
        if crate in V8_CRATES:
            continue
        picks = ENGINE_PICKERS.get(crate, set())
        for name, section in sorted(set(dependencies(manifest))):
            if name in WASMTIME_DEPENDENCIES and crate not in WASMTIME_CRATES:
                problems.append(f"crates/{crate}/Cargo.toml: `{name}` in [{section}], but wasmtime stays in {', '.join(sorted(WASMTIME_CRATES))}")
            if name not in V8_DEPENDENCIES or (name == "dom_js" and section in picks):
                continue
            problems.append(f"crates/{crate}/Cargo.toml: `{name}` in [{section}], but {crate} is engine-neutral")

    problems += front_problems()
    problems += ipc_core_problems()
    for problem in problems:
        print(problem)
    if problems:
        return 1
    print("V8 is confined to bindings, dom_js and gc_bench; dom_js has one front end; ui, l10n, media_ffmpeg, media_platform, gl_angle and allocator depend on no browser crate; ipc's core makes no system call")
    return 0


# The front end `dom_js` has (`impl ... Front for`): the one every
# member's call runs on.
DOM_JS_FRONTS = {"InfoFront"}


def front_problems(root: Path = ROOT) -> list[str]:
    """`dom_js` has one front end of V8's, `InfoFront`: every member's call
    runs on it, script and all, and so do the named properties'
    interceptors. A second `impl Front` is a second copy of each
    conversion to keep alike."""
    problems = []
    for path in sorted((root / "crates" / "dom_js" / "src").glob("*.rs")):
        for number, line in enumerate(path.read_text(encoding="utf-8").splitlines(), 1):
            found = re.match(r"impl\b.*\bFront for (\w+)", line)
            if found and found.group(1) not in DOM_JS_FRONTS:
                problems.append(f"{path.relative_to(root).as_posix()}:{number}: a front end `{found.group(1)}`, but "
                                f"dom_js's members run on `InfoFront` alone (crates/dom_js/README.md)")
    return problems


# --- spans --------------------------------------------------------------------

# `tracing`'s span macros (and `#[instrument]`), named in code: each builds,
# enters and drops an empty span when the trace doesn't take it.
TRACING_SPAN = re.compile(
    r"\btracing::(?:(?:trace|debug|info|warn|error)_span|span)!|\binstrument\b"
    r"|use\s+tracing::.*\b(?:trace|debug|info|warn|error)_span\b"
)
# The files that may name them, with why.
SPANS_ALLOWED = {
    "crates/trace_event/src/lib.rs": "its macros wrap them",
    "crates/shell/src/trace.rs": "the trace's own tests make tracing's spans, entered by hand too",
    "crates/ipc/src/trace.rs": "ipc stands alone, without trace_event: its own macro, behind the same check",
}


def cmd_spans(args: argparse.Namespace) -> int:
    """machopo's spans are `trace_event`'s (`trace_event!`, `info_event!`,
    `in_scope`): each made only when the trace takes its level, as
    Chromium's `TRACE_EVENT0` looks at its category's flag first.
    `tracing`'s span macros and `#[instrument]` build, enter and drop an
    empty span otherwise, on every call of the code they are in. Only the
    files of `SPANS_ALLOWED` in this script name them. Comments aren't
    read."""
    problems = []
    for path in sorted((ROOT / "crates").glob("*/**/*.rs")):
        relative = path.relative_to(ROOT).as_posix()
        if relative in SPANS_ALLOWED or "/target/" in relative:
            continue
        for number, line in enumerate(path.read_text(encoding="utf-8").splitlines(), 1):
            code = line.split("//", 1)[0]
            if TRACING_SPAN.search(code):
                problems.append(f"{relative}:{number}: tracing's span macro: trace_event::trace_event! (or info_event!, in_scope)")

    for problem in problems:
        print(problem)
    if problems:
        return 1
    print("machopo's spans are trace_event's")
    return 0


# --- boundary -----------------------------------------------------------------

# The renderer runs as threads of the browser process (RFC 0004 is
# postponed), but keeps to the process boundary, as if it were a process of
# its own: docs/architecture.md, "process 的邊界", has the rules and the
# exceptions; these lists are its exceptions, each with why, and an entry
# goes once its exception is fixed.

# The crates of the renderer's side: what would run in a renderer process
# (`gfx` runs in both).
RENDERER_SIDE = {
    "gfx", "text", "renderer", "compositor", "compositor_paint", "raster", "paint", "layout", "style_resolver", "style", "css",
    "html", "computed_style", "bindings",
    "dom", "dom_api", "dom_api_macros", "dom_js", "media", "media_ffmpeg", "media_platform",
    "webcrypto", "webgl", "xpath",
    "dom_wasm",
}
# What they must not depend on: the browser's side.
# `ui` too: the renderer draws its own way (Blink), not with the browser's UI
# framework.
BROWSER_SIDE = {"audio", "blob_storage", "browser", "indexed_db", "net", "os_crypt", "viz", "viz_platform", "gl_angle", "shell", "ui"}
# What their code must not name: Viz's whole queue (the renderer gets a
# `CompositorFrameSinkSender`, bound to its sink).
RENDERER_SIDE_FORBIDDEN = re.compile(r"\bVizMsg\b")

# In `protocol`, what doesn't cross a process: skipped fields, trait
# objects, weak references, closures and function pointers. Lines (trimmed)
# allowed, by file, with why.
PROTOCOL_NOT_SERIALIZABLE = re.compile(
    r"serde\(skip\)|\bArc<dyn\b|\bBox<dyn\b|\bRc<|\bWeak<|\bfn\(|\bimpl\s+Fn|\bdyn\s+Fn"
)
PROTOCOL_ALLOWED = {
    "crates/protocol/src/bounded.rs": {
        "_marker: PhantomData<fn() -> T>,":
            "zero-sized type marker for `BoundedWire`, not a runtime function pointer",
    },
    "crates/protocol/src/viz.rs": {
        # Between the browser and Viz within a process: a GPU process's
        # `gpu_channel::ToGpu` has none of it.
        "#[serde(skip)]": "the client's end, `FrameSinkClient`",
        # What the GPU process's IO thread holds for Viz, whose queue it is in.
        "pub struct HeldForRaster(pub Vec<Option<Arc<dyn Any + Send + Sync>>>);":
            "within the process Viz is in",
        "GpuRasterFrom(ChildProcessId, ToGpuRaster, #[serde(skip)] HeldForRaster),":
            "within the process Viz is in",
        # A client's end within the process Viz is in: the browser's, or
        # the GPU process's, which writes to the channel back.
        "send: Option<Arc<dyn Fn(CompositorFrameSinkClientMsg) + Send + Sync>>,":
            "the client's end within the process Viz is in",
        "pub fn new(send: impl Fn(CompositorFrameSinkClientMsg) + Send + Sync + 'static) -> Self {":
            "the client's end within the process Viz is in",
    },
    "crates/protocol/src/memory_instrumentation.rs": {
        "pub fn answer(self, send: impl FnOnce(MemoryDumpAnswer) + Send + 'static) {":
            "how the process that is asked sends its answer: a function's, not a message's",
    },
    "crates/protocol/src/gpu_raster.rs": {
        # As a sink's client's end is, a renderer process's.
        "#[serde(skip)]": "the renderer process's end, `GpuRasterClient`",
        "send: Option<Arc<dyn Fn(GpuRasterClientMsg) + Send + Sync>>,":
            "the renderer process's end within the process Viz is in",
        "give: Option<Arc<dyn Fn(CanvasRows) + Send + Sync>>,":
            "the renderer process's end within the process Viz is in",
        "send: impl Fn(GpuRasterClientMsg) + Send + Sync + 'static,":
            "the renderer process's end within the process Viz is in",
        "give: impl Fn(CanvasRows) + Send + Sync + 'static,":
            "the renderer process's end within the process Viz is in",
    },
    "crates/protocol/src/gpu_channel.rs": {
        "client: impl FnOnce(FrameSinkId, ChildProcessId) -> FrameSinkClient,":
            "the GPU process makes a registered sink's client's end as it reads the message, by "
            "the channel of the sink's process: a function's argument, not a message",
    },
    "crates/protocol/src/prescan.rs": {
        "mut found: impl FnMut(&[(Vec<u8>, Vec<u8>)]) -> Option<T>,":
            "HTML's prescan walk over a document's start, which both sides run: a function, not a message",
    },
    "crates/protocol/src/request.rs": {
        "pub fn respond(self, reply: impl FnOnce(u64) -> W::Msg) {":
            "the answering side's `Responder` makes its answer: a function's argument, not a message",
        "pub fn try_respond(mut self, reply: impl FnOnce(u64) -> W::Msg) -> Result<(), SendError> {":
            "the answering side's `Responder` makes its answer: a function's argument, not a message",
        "pub fn send_part(mut self, part: impl FnOnce(u64) -> W::Msg) -> Result<Self, SendError> {":
            "the answering side's `Responder` makes a part of its answer: a function's argument, not a message",
    },
    "crates/protocol/src/unverified.rs": {
        "pub fn verify_with<R>(self, check: impl FnOnce(T) -> R) -> R {":
            "explicit verification callback unpacking `Unverified<T>` in-process: a function's argument, not a message",
        "pub fn verify_ref<R>(&self, check: impl FnOnce(&T) -> R) -> R {":
            "explicit verification callback inspecting `Unverified<T>` in-process: a function's argument, not a message",
    },
}

# In `protocol`, bytes that aren't a `BigBuffer`: every run of bytes in a
# message is one, so that a large one can leave the message for shared
# memory without each field having to ask (or a `RelayBuffer`, where the
# browser hands the bytes of one renderer on to another without reading
# them). The files of those two types themselves are skipped. Lines
# (trimmed) allowed, by file, with why.
PROTOCOL_RAW_BYTES = re.compile(r"\bVec<u8>|\[u8\]>|\bBytes\b")
PROTOCOL_BIG_BUFFER = (
    "crates/protocol/src/big_buffer.rs",
    "crates/protocol/src/bounded.rs",
    "crates/protocol/src/relay_buffer.rs",
)
PROTOCOL_BYTES_ALLOWED = {
    "crates/protocol/src/webgl/command.rs": {
        "pub fn push(batch: &mut Vec<u8>, command: &Command<'_>) -> Result<(), NoRoom> {":
            "a batch as it is written, which goes in a message as a `BoundedBigBuffer`",
        "struct Tail<'a>(&'a mut Vec<u8>);":
            "what `push` writes at the end of",
    },
    "crates/protocol/src/prescan.rs": {
        "mut found: impl FnMut(&[(Vec<u8>, Vec<u8>)]) -> Option<T>,":
            "a `<meta>`'s attributes as the prescan reads them: a function's, not a message's",
        "fn attribute(bytes: &[u8], i: &mut usize) -> Option<(Vec<u8>, Vec<u8>)> {":
            "the prescan's \"get an attribute\": a function's, not a message's",
    },
    "crates/protocol/src/indexed_db.rs": {
        "pub fn encode_sortable(&self) -> Vec<u8> {":
            "local UTF-16 sortable SQLite blob encoder, not an IPC message field (`EncodedIdbKey` uses `BigBuffer`)",
        "pub fn encode_sortable_into(&self, out: &mut Vec<u8>) {":
            "local encoder scratch buffer, not an IPC message field",
        "Binary(Vec<u8>),":
            "decoded in-memory `IdbKey` (not `Serialize`); wire keys travel as `EncodedIdbKey(BigBuffer)`",
        "pub fn encode_blob(&self) -> Result<Vec<u8>, KeyError> {":
            "local SQLite metadata `keyPath` blob encoder, not an IPC message field",
        "fn encode_f64(value: f64, out: &mut Vec<u8>) {":
            "local encoder scratch buffer, not an IPC message field",
        "fn encode_utf16_units(units: &[u16], out: &mut Vec<u8>) {":
            "local encoder scratch buffer, not an IPC message field",
        "fn encode_binary(bytes: &[u8], out: &mut Vec<u8>) {":
            "local encoder scratch buffer, not an IPC message field",
        "fn read_encoded_binary(bytes: &[u8], pos: &mut usize) -> Result<Vec<u8>, KeyError> {":
            "local decoder helper returning decoded `IdbKey::Binary`, not an IPC message field",
    },
}

# State shared by every renderer in the process: statics with interior
# mutability on the renderer's side. Allowed, by (file, name), with why.
MUTABLE_STATIC = re.compile(
    r"^\s*(?:pub(?:\([a-z]+\))?\s+)?static\s+(?:mut\s+)?([A-Z_][A-Z0-9_]*)\s*:\s*([^=]*)"
)
INTERIOR_MUTABILITY = re.compile(r"\b(?:Mutex|RwLock|LazyLock|OnceLock|OnceCell|Once|Cell|RefCell|Atomic\w+)\b")
STATICS_ALLOWED = {
    ("crates/dom/src/time_clamper.rs", "SECRET"):
        "the time clamper's secret, one per process as Blink's `TimeClamper`'s: renderers sharing a process share it, "
        "which gives one page nothing of another's (it only places each tick's threshold, the same for any page)",
    ("crates/gfx/src/lib.rs", "IMAGE_IDS"): "an id counter: ids only tell objects of one process apart",
    ("crates/paint/src/paint_controller.rs", "IDS"): "an id counter",
    ("crates/compositor/src/layer.rs", "IDS"): "an id counter",
    ("crates/dom/src/names.rs", "SERIALS"):
        "the threads' serials given so far: a serial only tells threads of one process apart",
    ("crates/dom/src/names.rs", "SERIAL"): "the thread's serial (thread-local)",
    ("crates/style/src/lib.rs", "USER_AGENT"):
        "the UA stylesheet's index, made once on a thread (thread-local: its names are numbered on that thread)",
    ("crates/bindings/src/sandbox_allocator.rs", "ALLOCATOR"):
        "what gives `ArrayBuffer`s their memory: V8's sandbox is a process's, and has one allocator (as Chrome's "
        "partition for them); it holds free memory, zeroed before anyone gets it",
    ("crates/bindings/src/sandbox_allocator.rs", "NEXT"):
        "which part of that memory a new thread takes from first: only spreads the threads",
    ("crates/bindings/src/trace.rs", "SCRIPT_DEPTH"): "how deep in script a thread is (thread-local)",
    ("crates/bindings/src/trace.rs", "STOPPED_AGAIN"):
        "the thread's isolate asked to stop again until its next script (thread-local)",
    ("crates/bindings/src/trace.rs", "RECORDING"):
        "whether the process's trace records: the trace is a process's (Perfetto's session, as V8's platform), so "
        "a renderer in a process of its own has its own flag, set as its own trace starts",
    ("crates/renderer/src/worker_thread.rs", "ENGINE_GONE"):
        "a unit test's flag, set as its worker's engine goes (its module is the tests')",
    ("crates/renderer/src/worker_thread.rs", "DRAWS"): "who hears what a unit test's worker's engine does, as ENGINE_GONE",
    ("crates/renderer/src/worker_thread.rs", "DRAWS_2D"): "as DRAWS, of the engine that draws with a 2D context",
    ("crates/bindings/src/unified_heap.rs", "RECEIVER_UNWRAPS"): "tests' counters (thread-local)",
    ("crates/media_ffmpeg/src/d3d12.rs", "WARP"): "the unit tests' turns with the CPU's device, which a process has one of",
    ("crates/media_platform/src/macos/library.rs", "LIBRARY"):
        "where the system's decoders of AAC are, looked up once: the same in every process, and each renderer process "
        "looks before it is in its sandbox",
    ("crates/media_platform/src/windows/library.rs", "LIBRARY"): "the same, of Windows'",
    ("crates/media_ffmpeg/src/system/library.rs", "LIBRARY"):
        "what the system's FFmpeg decodes, looked up once: the same in every process, and each renderer process looks "
        "before it is in its sandbox",
    ("crates/media_ffmpeg/src/system/library.rs", "FUNCTIONS"): "where that has its functions, the same",
    ("crates/media_ffmpeg/src/libva.rs", "LIBVA"):
        "where the system's libva has its functions, looked up once: the same in every process, and only the GPU "
        "process looks",
    ("crates/raster/src/playback_tests/gpu.rs", "GPU"): "the unit tests' turns with the GPU, which they share",
    ("crates/renderer/src/frame_view.rs", "NEXT_DOCUMENT_ID"):
        "the renderer's next document id (thread-local: each renderer's thread its own)",
    ("crates/bindings/src/isolate_state.rs", "INFO_SCOPES"): "tests' counters (thread-local)",
    ("crates/bindings/src/isolate_state.rs", "INFO_HANDLES"): "tests' counters (thread-local)",
    ("crates/dom_js/src/info_front.rs", "SIZE_REPORT_SCOPES"): "tests' counters (thread-local)",
    ("crates/dom_js/src/front.rs", "NAMES_BY_IDENTITY"): "tests' counters (thread-local)",
    ("crates/dom_api/src/typed.rs", "PLAIN_ATTRIBUTES"):
        "which fixed names are plain attribute names, computed once from the fixed names' table: the same in every "
        "process",
    ("crates/dom_api/src/typed.rs", "PLAIN"):
        "which fixed names are plain element names, computed once from the fixed names' table: the same in every "
        "process",
    ("crates/css/src/rule_set.rs", "RULES_ADDED"): "tests' counters (thread-local)",
    ("crates/css/src/stylesheet.rs", "RULES_RESOLVED"): "tests' counters (thread-local)",
    ("crates/dom/src/names.rs", "TABLE"):
        "the names with no fixed number, as Blink's AtomicStringTable (thread-local: each renderer's main thread "
        "has its own)",
    ("crates/dom/src/string.rs", "VALUES"):
        "the interned attribute values, as Blink's AtomicStringTable (thread-local: each renderer's main thread "
        "has its own)",
    ("crates/style/src/query.rs", "CACHE"):
        "parsed selectors by their text, as Blink's SelectorQueryCache (thread-local: their names are numbered on "
        "the thread, and each renderer's main thread has its own)",
    ("crates/dom/src/ids.rs", "ID_WALKS"): "tests' counters (thread-local)",
    ("crates/dom/src/ids.rs", "TABLE_CHANGES"): "tests' counters (thread-local)",
    ("crates/dom/src/shadow.rs", "RETARGETS"): "tests' counters (thread-local)",
    ("crates/dom/src/form.rs", "FORM_WALKS"): "tests' counters (thread-local)",
    ("crates/dom/src/form.rs", "DISABLED_WALKS"): "tests' counters (thread-local)",
    ("crates/dom/src/collection.rs", "COLLECTION_STEPS"): "tests' counters (thread-local)",
    ("crates/dom/src/input.rs", "INPUT_TYPE_CHANGES"): "tests' counters (thread-local)",
    ("crates/dom/src/lib.rs", "ATTRIBUTE_LISTS"): "tests' counters (thread-local)",
    ("crates/style/src/query.rs", "FULL_MATCHES"): "tests' counters (thread-local)",
    ("crates/style/src/query.rs", "COMPOUND_ELEMENTS"): "tests' counters (thread-local)",
    ("crates/dom_api/src/frame.rs", "FRAME_TREE_WALKS"): "tests' counters (thread-local)",
    ("crates/dom_api/src/window.rs", "DOCUMENT_GETS"): "tests' counters (thread-local)",
    ("crates/dom_api/src/xpath/evaluate.rs", "NODES_WALKED"): "tests' counters (thread-local)",
    ("crates/dom_api/src/activation.rs", "CLICKING"):
        "the elements a synthetic click is being dispatched at, as Blink's nodes_dispatching_simulated_clicks "
        "(thread-local, by id: each renderer's main thread has its own)",
    ("crates/dom/src/style.rs", "PASSED_OVER"):
        "the changes the DOM didn't note for style, kept for style's check of them (the debug build's; "
        "thread-local, by document)",
    ("crates/html/src/fast_path.rs", "FAST_PARSES"): "tests' counters (thread-local)",
    ("crates/html/src/fast_path.rs", "DECODES"): "tests' counters (thread-local)",
    ("crates/raster/src/lib.rs", "DRAWS_INTO"): "tests' counters (thread-local)",
    ("crates/raster/src/vello_backend.rs", "CONTEXT"):
        "a raster thread's Vello context, kept from tile to tile for its allocations (thread-local)",
    ("crates/raster/src/vello_backend.rs", "SKIPPED"):
        "how many times a raster thread left something out, for its log (thread-local)",
    ("crates/dom_wasm/src/lib.rs", "STATE"):
        "thread-local: the DOM of each renderer's main thread's wasm engine, which installs it (a store's data must be `Send`)",
    ("crates/bindings/src/gc_platform.rs", "DEFERRED"):
        "thread-local: background GC jobs held during CppHeap::InitializeMarking on an isolate's thread until "
        "CppHeap::StartMarking flushes them",
    ("crates/bindings/src/platform.rs", "PLATFORM"): "V8's platform: one per process, as in Chromium",
    ("crates/bindings/src/platform_tasks.rs", "TASKS"):
        "V8's platform's foreground tasks, kept apart by isolate: part of the one platform per process",
    ("crates/bindings/src/script_state.rs", "WRAP_TAGS_CHECKED"): "a one-time check of V8's build",
}


# --- protocol MaxWireLen & legacy_unbounded ratchet ---------------------------

# Files under `crates/protocol/src/` that define non-cross-process protocols
# (browser <-> automation CDP JSON) or the wire container primitives themselves.
PROTOCOL_WIRE_LEN_SKIP_FILES = (
    "crates/protocol/src/automation.rs",
    "crates/protocol/src/big_buffer.rs",
    "crates/protocol/src/bounded.rs",
    "crates/protocol/src/relay_buffer.rs",
)

# `Serialize` structs/enums in cross-process protocol modules that do not cross
# a process boundary (in-process browser <-> Viz only) and therefore omit
# `MaxWireLen`. Shrink-only: stale entries fail.
PROTOCOL_NO_MAX_WIRE_LEN_ALLOWED = {
    "crates/protocol/src/gpu_raster.rs": {
        "GpuRasterClient": "a renderer process's end within the process Viz is in, handed to Viz",
    },
    "crates/protocol/src/viz.rs": {
        "FrameSinkClient": "a client's end within the process Viz is in, handed to Viz",
        "VizMsg": "browser -> Viz within a process; `gpu_channel::ToGpu` crosses to a GPU process",
    },
}

# `Serialize` structs/enums in cross-process protocol modules that are carried
# strictly inside `BoundedWire<T, MAX>` (never embedded directly in a
# `#[derive(MaxWireLen)]` message, which Rust enforces statically because these
# types do not implement `MaxWireLen`). Entries must not overlap with
# `PROTOCOL_ROOT_MESSAGE_LIMIT` or `PROTOCOL_NO_MAX_WIRE_LEN_ALLOWED`; stale
# entries fail.
PROTOCOL_BOUNDED_WIRE_INNER_TYPES = {
    "crates/protocol/src/indexed_db.rs": {
        "IdbString": "carried inside BoundedIdbOp/BoundedIdbMetadata/BoundedIdbDatabases",
        "EncodedIdbKey": "carried inside BoundedIdbOp/BoundedIdbOpResult",
        "IdbKeyRange": "carried inside BoundedIdbOp",
        "IdbKeyPath": "carried inside BoundedIdbOp/BoundedIdbMetadata",
        "IdbIndexMetadata": "carried inside BoundedIdbMetadata",
        "IdbObjectStoreMetadata": "carried inside BoundedIdbMetadata",
        "IdbDatabaseMetadata": "carried inside BoundedIdbMetadata",
        "IdbDatabaseInfo": "carried inside BoundedIdbDatabases",
        "IdbWireValue": "carried inside BoundedIdbOpResult",
        "IdbWireRecord": "carried inside BoundedIdbOpResult",
        "IdbWireIndexKey": "carried inside BoundedIdbOp",
        "IdbWireIndexKeys": "carried inside BoundedIdbOp",
        "IdbWireResolvedIndexKeys": "carried inside BoundedIdbOp",
        "IdbWireIndexBackfillEntry": "carried inside BoundedIdbOp",
        "IdbWireCursorEntry": "carried inside BoundedIdbOpResult",
        "IdbWireOp": "carried inside BoundedIdbOp",
        "IdbWireOpResult": "carried inside BoundedIdbOpResult",
    },
    "crates/protocol/src/renderer.rs": {
        "DevToolsSessionStatePayload": "carried inside DevToolsSessionState (BoundedWire)",
    },
    "crates/protocol/src/webgl/command.rs": {
        "Blocks": "carried inside Command",
        "ClearValues": "carried inside Command",
        "Command": "many carried inside WebGlMsg::Commands (BoundedBigBuffer)",
        "Data": "carried inside Command",
        "Part": "carried inside Command",
        "PixelStoreParams": "carried inside Command",
        "Texels": "carried inside Command",
        "UniformKind": "carried inside Command",
    },
}

# Root cross-process message enums that must carry `#[wire_len(check_message_limit)]`
# so every non-legacy variant is statically asserted to fit inside
# `ipc::core::frame::MAX_PAYLOAD_LEN` (minus the `Routed` / `ToSink` envelope).
PROTOCOL_ROOT_MESSAGE_LIMIT = {
    "crates/protocol/src/audio.rs": ("AudioHostRequest", "AudioClientEvent"),
    "crates/protocol/src/blob.rs": ("BlobHostRequest", "BlobClientEvent"),
    "crates/protocol/src/broadcast_channel.rs": ("BroadcastChannelHostRequest", "BroadcastChannelEvent"),
    "crates/protocol/src/indexed_db.rs": ("IdbHostRequest", "IdbClientEvent"),
    "crates/protocol/src/renderer.rs": ("RendererMsg", "CompositorMsg", "RendererHostMsg"),
    "crates/protocol/src/gpu_channel.rs": ("ToGpu", "ToClient"),
    "crates/protocol/src/gpu_raster.rs": ("GpuRasterMsg", "GpuRasterClientMsg"),
    "crates/protocol/src/viz.rs": ("CompositorFrameSinkMsg", "VizHostMsg"),
    "crates/protocol/src/webdriver.rs": ("WebDriverCommand",),
    "crates/protocol/src/webgl.rs": ("WebGlMsg", "WebGlClientMsg"),
    "crates/protocol/src/websocket.rs": ("WebSocketHostRequest", "WebSocketClientEvent"),
}

# Shrink-only per-file count of `#[wire_len(legacy_unbounded)]` attributes in
# non-test `crates/protocol/src/` code. Adding any new unbounded field fails;
# migrating legacy fields requires lowering or removing the count here.
PROTOCOL_LEGACY_UNBOUNDED = {
    "crates/protocol/src/blob.rs": 9,
    "crates/protocol/src/font.rs": 4,
    "crates/protocol/src/input.rs": 4,
    "crates/protocol/src/network.rs": 29,
    "crates/protocol/src/renderer.rs": 63,
    "crates/protocol/src/webdriver.rs": 26,
}

# Audited Track 2b manual `impl MaxWireLen` outside `bounded.rs`:
# maps `(relative_path, TypeName)` to audit note + worst-case unit test name.
PROTOCOL_MANUAL_MAX_WIRE_LEN: dict[tuple[str, str], str] = {
    ("crates/protocol/src/viz.rs", "CompositorFrame"):
        "its quads, shared quad states, passes and resources up to `check`'s joint limits; "
        "`a_frame_at_every_limit_is_as_long_as_its_bound`",
    ("crates/protocol/src/viz.rs", "CompositorRenderPass"):
        "a pass alone with all of a frame's quads and states (`check`'s limits are the frame's); "
        "`a_frame_at_every_limit_is_as_long_as_its_bound`",
    ("crates/protocol/src/viz.rs", "CompositorFrameMetadata"):
        "`check`'s limit of activation dependencies; `a_frame_at_every_limit_is_as_long_as_its_bound`",
    ("crates/protocol/src/viz.rs", "HitTestRegionList"):
        "`check`'s limit of hit-test regions; `a_frame_at_every_limit_is_as_long_as_its_bound`",
    ("crates/protocol/src/viz.rs", "AggregatedHitTestRegions"):
        "the aggregation's limit of regions, which its constructor and its reader keep; "
        "`the_longest_hit_test_list_is_as_long_as_its_bound`",
    ("crates/protocol/src/renderer.rs", "CloneableMessage"):
        "`check`'s limits of `ImageBitmap`s and blobs, and its bytes in the message (each buffer's "
        "when it has them there, its blobs' types, names and bytes) together; "
        "`a_message_at_every_limit_is_as_long_as_its_bound`",
    ("crates/protocol/src/renderer.rs", "TransferableMessage"):
        "`check`'s limits of objects and blobs, the longest kind of each, and its bytes in the message "
        "(each buffer's when it has them there, its blobs' types, names and bytes) together; "
        "`a_message_at_every_limit_is_as_long_as_its_bound`",
    ("crates/protocol/src/renderer.rs", "TransferredArrayBuffer"):
        "one alone with all a message's bytes in the message (`check`'s limits are the message's); "
        "`a_message_at_every_limit_is_as_long_as_its_bound`",
    ("crates/protocol/src/renderer.rs", "TransferredImageBitmap"):
        "one alone with all a message's bytes in the message (`check`'s limits are the message's); "
        "`a_message_at_every_limit_is_as_long_as_its_bound`",
}

CFG_TEST_MOD = re.compile(r"#\[\s*cfg\s*\(\s*test\s*\)\s*\](?:\s*#\[[^\]]*\])*\s*(?:pub(?:\([^)]*\))?\s+)?mod\s+\w+\s*\{")
ITEM_DECL = re.compile(r"^\s*(?:pub(?:\([^)]*\))?\s+)?(struct|enum|fn|impl|const|static|type|trait|mod|use)\b(?:\s+(\w+))?")
MANUAL_MAX_WIRE_LEN = re.compile(r"\bimpl\b[^{]*\bMaxWireLen\s+for\s+(\w+)")
MANUAL_SERIALIZE = re.compile(r"\bimpl\b[^{]*\bSerialize\s+for\s+(\w+)")


def strip_cfg_test_modules(text: str) -> str:
    """Replaces `#[cfg(test)] mod ... { ... }` bodies with blank lines,
    preserving line numbers of non-test code."""
    out = list(text)
    pos = 0
    while m := CFG_TEST_MOD.search(text, pos):
        start = m.start()
        i = m.end()  # right after the opening `{`
        depth = 1
        in_string = False
        in_line_comment = False
        while i < len(text) and depth > 0:
            c = text[i]
            if in_line_comment:
                if c == "\n":
                    in_line_comment = False
            elif in_string:
                if c == "\\" and i + 1 < len(text):
                    i += 1
                elif c == '"':
                    in_string = False
            else:
                if c == "/" and i + 1 < len(text) and text[i + 1] == "/":
                    in_line_comment = True
                    i += 1
                elif c == '"':
                    in_string = True
                elif c == "{":
                    depth += 1
                elif c == "}":
                    depth -= 1
            i += 1
        for k in range(start, i):
            if out[k] != "\n":
                out[k] = " "
        pos = i
    return "".join(out)


def _protocol_items_with_attrs(text: str):
    """Yields `(line, kind, name, attrs)` for every top-level `struct`/`enum`
    declaration in `text`, where `attrs` is the list of attribute bodies
    attached directly above it."""
    # Strip line comments while preserving newlines so positions map cleanly.
    code = re.sub(r"//[^\n]*", lambda m: " " * len(m.group(0)), text)
    # Collect `(start_offset, end_offset, line, inner, body)` for all attributes.
    attrs_by_end: list[tuple[int, int, int, bool, str]] = []
    for match in ATTRIBUTE_START.finditer(code):
        depth, i, in_string = 1, match.end(), False
        while i < len(code) and depth:
            c = code[i]
            if in_string:
                if c == "\\":
                    i += 1
                elif c == '"':
                    in_string = False
            elif c == '"':
                in_string = True
            elif c == "[":
                depth += 1
            elif c == "]":
                depth -= 1
            i += 1
        line = code.count("\n", 0, match.start()) + 1
        attrs_by_end.append((match.start(), i, line, match.group(1) == "!", code[match.end() : i - 1]))

    # Track attributes immediately preceding each top-level item.
    lines = code.splitlines(keepends=True)
    line_starts = []
    offset = 0
    for ln in lines:
        line_starts.append(offset)
        offset += len(ln)

    attr_idx = 0
    pending: list[str] = []
    brace_depth = 0
    for line_no, raw_line in enumerate(lines, 1):
        start_off = line_starts[line_no - 1]
        end_off = start_off + len(raw_line)
        # Advance brace depth only after checking declarations at depth 0.
        if brace_depth == 0:
            while attr_idx < len(attrs_by_end) and attrs_by_end[attr_idx][0] < end_off:
                a_start, a_end, _, inner, body = attrs_by_end[attr_idx]
                if not inner and a_start >= start_off:
                    pending.append(body)
                attr_idx += 1
            stripped = raw_line.strip()
            if stripped and not stripped.startswith("#") and not stripped.startswith("]"):
                m = ITEM_DECL.match(raw_line)
                if m:
                    kind, name = m.group(1), m.group(2)
                    if kind in ("struct", "enum") and name:
                        yield line_no, kind, name, list(pending)
                    pending.clear()
        # Update brace depth ignoring string literals on this line.
        in_str = False
        i = 0
        while i < len(raw_line):
            c = raw_line[i]
            if in_str:
                if c == "\\":
                    i += 1
                elif c == '"':
                    in_str = False
            elif c == '"':
                in_str = True
            elif c == "{":
                brace_depth += 1
            elif c == "}":
                brace_depth = max(0, brace_depth - 1)
                if brace_depth == 0:
                    pending.clear()
            i += 1


def protocol_wire_len_problems(
    root: Path = ROOT,
    *,
    legacy_counts: dict[str, int] = PROTOCOL_LEGACY_UNBOUNDED,
    manual_impls: dict[tuple[str, str], str] = PROTOCOL_MANUAL_MAX_WIRE_LEN,
    no_mwl_allowed: dict[str, dict[str, str]] = PROTOCOL_NO_MAX_WIRE_LEN_ALLOWED,
    bounded_wire_inner: dict[str, dict[str, str]] = PROTOCOL_BOUNDED_WIRE_INNER_TYPES,
    root_limits: dict[str, tuple[str, ...]] = PROTOCOL_ROOT_MESSAGE_LIMIT,
    skip_files: tuple[str, ...] = PROTOCOL_WIRE_LEN_SKIP_FILES,
) -> list[str]:
    """Enforces compile-time `MaxWireLen` rules on `crates/protocol/src/`:
    - No new `#[wire_len(legacy_unbounded)]` attributes (shrink-only per-file count).
    - Every `Serialize` struct/enum in cross-process protocol modules derives
      `MaxWireLen` (or is in the audited Track 2b manual list, the strictly
      in-process list, or the `BoundedWire` inner-payload list).
    - Every manual `impl MaxWireLen` outside `bounded.rs` is registered in the
      audited list.
    - Every root cross-process message enum carries `#[wire_len(check_message_limit)]`.
    """
    problems: list[str] = []
    proto_dir = root / "crates" / "protocol" / "src"
    if not proto_dir.is_dir():
        return problems

    seen_files: set[str] = set()
    seen_manual: set[tuple[str, str]] = set()
    seen_no_mwl: set[tuple[str, str]] = set()
    seen_bounded_inner: set[tuple[str, str]] = set()
    seen_roots: set[tuple[str, str]] = set()

    for path in sorted(proto_dir.rglob("*.rs")):
        rel = path.relative_to(root).as_posix()
        seen_files.add(rel)
        text = strip_cfg_test_modules(path.read_text(encoding="utf-8"))

        # 1. Count `#[wire_len(legacy_unbounded)]` attributes.
        legacy_count = 0
        for _line, inner, body in rust_attributes(text):
            if not inner and re.fullmatch(r"\s*wire_len\s*\(\s*legacy_unbounded\s*\)\s*", body):
                legacy_count += 1
        allowed_legacy = legacy_counts.get(rel, 0)
        if legacy_count > allowed_legacy:
            problems.append(
                f"{rel}: has {legacy_count} `#[wire_len(legacy_unbounded)]` attributes "
                f"(allowed {allowed_legacy}): use a bounded type (`BoundedString`, `BoundedVec`, "
                "`BoundedBigBuffer`, `BoundedRelayBuffer`, or `BoundedWire`) instead"
            )
        elif legacy_count < allowed_legacy:
            problems.append(
                f"{rel}: `#[wire_len(legacy_unbounded)]` dropped to {legacy_count} "
                f"(listed {allowed_legacy}): lower or remove its entry in PROTOCOL_LEGACY_UNBOUNDED"
            )

        # 2. Audited manual `impl MaxWireLen` outside `bounded.rs`.
        if rel != "crates/protocol/src/bounded.rs":
            for number, line in enumerate(text.splitlines(), 1):
                code = line.split("//", 1)[0]
                if m := MANUAL_MAX_WIRE_LEN.search(code):
                    key = (rel, m.group(1))
                    seen_manual.add(key)
                    if key not in manual_impls:
                        problems.append(
                            f"{rel}:{number}: manual `impl MaxWireLen for {m.group(1)}` outside bounded.rs: "
                            "use `#[derive(MaxWireLen)]`, or register in PROTOCOL_MANUAL_MAX_WIRE_LEN with a worst-case test"
                        )

        if rel in skip_files:
            continue

        # 3. Every `Serialize` struct/enum must have `MaxWireLen`, and root enums
        #    must carry `#[wire_len(check_message_limit)]`.
        allowed_types = no_mwl_allowed.get(rel, {})
        inner_types = bounded_wire_inner.get(rel, {})
        expected_roots = set(root_limits.get(rel, ()))
        for name in sorted(set(inner_types) & expected_roots):
            problems.append(
                f"{rel}: root message `{name}` must not be listed in PROTOCOL_BOUNDED_WIRE_INNER_TYPES"
            )
        for name in sorted(set(inner_types) & set(allowed_types)):
            problems.append(
                f"{rel}: `{name}` is listed in both PROTOCOL_NO_MAX_WIRE_LEN_ALLOWED and PROTOCOL_BOUNDED_WIRE_INNER_TYPES"
            )
        for line_no, _kind, name, attrs in _protocol_items_with_attrs(text):
            derive_text = " ".join(a for a in attrs if re.match(r"\s*derive\s*\(", a))
            has_serialize = bool(re.search(r"\bSerialize\b", derive_text))
            has_max_wire_len = bool(re.search(r"\bMaxWireLen\b", derive_text)) or (rel, name) in manual_impls
            if has_serialize and not has_max_wire_len:
                if name in allowed_types:
                    seen_no_mwl.add((rel, name))
                elif name in inner_types and name not in expected_roots:
                    seen_bounded_inner.add((rel, name))
                else:
                    problems.append(
                        f"{rel}:{line_no}: `{name}` derives `Serialize` without `MaxWireLen`: "
                        "add `#[derive(MaxWireLen)]` (or list in PROTOCOL_NO_MAX_WIRE_LEN_ALLOWED / PROTOCOL_BOUNDED_WIRE_INNER_TYPES)"
                    )
            if name in expected_roots:
                seen_roots.add((rel, name))
                has_limit = any(
                    re.fullmatch(r"\s*wire_len\s*\(\s*check_message_limit\s*\)\s*", a)
                    for a in attrs
                )
                if not has_limit:
                    problems.append(
                        f"{rel}:{line_no}: root message `{name}` is missing `#[wire_len(check_message_limit)]`"
                    )

        for number, line in enumerate(text.splitlines(), 1):
            code = line.split("//", 1)[0]
            if m := MANUAL_SERIALIZE.search(code):
                name = m.group(1)
                if name in inner_types:
                    seen_bounded_inner.add((rel, name))
                elif (rel, name) not in manual_impls and name not in allowed_types:
                    problems.append(
                        f"{rel}:{number}: manual `impl Serialize for {name}` without audited `MaxWireLen` entry"
                    )

    for rel, allowed in sorted(legacy_counts.items()):
        if rel not in seen_files and allowed > 0:
            problems.append(
                f"{rel}: listed in PROTOCOL_LEGACY_UNBOUNDED ({allowed}) but file does not exist: remove it"
            )
    for key in sorted(set(manual_impls) - seen_manual):
        problems.append(
            f"{key[0]}: `{key[1]}` in PROTOCOL_MANUAL_MAX_WIRE_LEN isn't there any more: remove it"
        )
    for rel, types in sorted(no_mwl_allowed.items()):
        for name in sorted(types):
            if (rel, name) not in seen_no_mwl:
                problems.append(
                    f"{rel}: `{name}` in PROTOCOL_NO_MAX_WIRE_LEN_ALLOWED isn't there any more: remove it"
                )
    for rel, types in sorted(bounded_wire_inner.items()):
        for name in sorted(types):
            if (rel, name) not in seen_bounded_inner and name not in set(root_limits.get(rel, ())):
                problems.append(
                    f"{rel}: `{name}` in PROTOCOL_BOUNDED_WIRE_INNER_TYPES isn't there any more (or now derives `MaxWireLen`): remove it"
                )
    for rel, names in sorted(root_limits.items()):
        for name in names:
            if (rel, name) not in seen_roots:
                problems.append(
                    f"{rel}: root message `{name}` in PROTOCOL_ROOT_MESSAGE_LIMIT not found"
                )

    return problems


# --- let_underscore_must_use ratchet (Rule 2: never discard send results) -----

# Boundary crates that enable `#![warn(clippy::let_underscore_must_use)]`
# (test-allowed at crate root) so discarding `.send()` results fails clippy.
MUST_USE_BOUNDARY_CRATES = ("browser", "compositor", "protocol", "renderer", "viz")

# Shrink-only per-file count of `#[expect(clippy::let_underscore_must_use, ...)]`
# attributes in non-test code of `MUST_USE_BOUNDARY_CRATES`. Adding a new
# `#[expect]` fails; fixing legacy sends requires lowering or removing the entry.
LET_UNDERSCORE_EXPECT_ALLOWED = {
    "crates/browser/src/content_settings.rs": 2,
    "crates/browser/src/font_data_service.rs": 1,
    "crates/browser/src/port_router.rs": 1,
    "crates/browser/src/render_process_host.rs": 6,
    "crates/browser/src/web_contents.rs": 1,
    "crates/compositor/src/begin_frame_observers.rs": 4,
    "crates/compositor/src/mojo_embedder.rs": 2,
    "crates/compositor/src/proxy_impl.rs": 2,
    "crates/compositor/src/proxy_main.rs": 1,
    "crates/renderer/src/blob.rs": 1,
    "crates/renderer/src/broadcast_channel.rs": 3,
    "crates/renderer/src/child_process.rs": 4,
    "crates/renderer/src/eventsource.rs": 2,
    "crates/renderer/src/loader.rs": 2,
    "crates/renderer/src/port_bridge.rs": 1,
    "crates/renderer/src/render_thread.rs": 9,
    "crates/renderer/src/render_thread/css_agent.rs": 1,
    "crates/renderer/src/render_thread/devtools.rs": 4,
    "crates/renderer/src/render_thread/documents.rs": 39,
    "crates/renderer/src/render_thread/dom_agent.rs": 1,
    "crates/renderer/src/render_thread/log_agent.rs": 1,
    "crates/renderer/src/render_thread/network_agent.rs": 1,
    "crates/renderer/src/render_thread/overlay_agent.rs": 1,
    "crates/renderer/src/render_thread/page_agent.rs": 1,
    "crates/renderer/src/websocket.rs": 7,
    "crates/renderer/src/worker_thread.rs": 7,
    "crates/viz/src/thread.rs": 3,
    "crates/viz/src/wgpu_renderer.rs": 1,
}

LET_UNDERSCORE_LINT = re.compile(r"\bclippy::let_underscore_must_use\b")
LINT_WARN_LEVEL = re.compile(r"\b(warn|deny|forbid)\s*\(")


def let_underscore_must_use_problems(
    root: Path = ROOT,
    *,
    crates: tuple[str, ...] = MUST_USE_BOUNDARY_CRATES,
    expect_allowed: dict[str, int] = LET_UNDERSCORE_EXPECT_ALLOWED,
) -> list[str]:
    """Enforces `clippy::let_underscore_must_use` across the 5 boundary crates:
    - Each crate root enables `#![warn(clippy::let_underscore_must_use)]`.
    - No `#[allow(clippy::let_underscore_must_use)]` outside crate-root
      `#![cfg_attr(test, allow(..., reason = "tests"))]`.
    - Every `#[expect(clippy::let_underscore_must_use, ...)]` in non-test code
      carries a non-empty `reason = "..."` and obeys the shrink-only ratchet.
    """
    problems: list[str] = []
    seen_files: set[str] = set()

    for crate in crates:
        crate_dir = root / "crates" / crate / "src"
        if not crate_dir.is_dir():
            problems.append(f"crates/{crate}/src: boundary crate missing")
            continue
        lib_rs = crate_dir / "lib.rs"
        has_warn = False

        for path in sorted(crate_dir.rglob("*.rs")):
            rel = path.relative_to(root).as_posix()
            seen_files.add(rel)
            text = strip_cfg_test_modules(path.read_text(encoding="utf-8"))
            expect_count = 0
            for line, inner, body in rust_attributes(text):
                if not LET_UNDERSCORE_LINT.search(body):
                    continue
                is_cfg_test = re.match(r"\s*cfg_attr\s*\(\s*test\s*,", body) is not None
                if inner and path == lib_rs and not is_cfg_test and LINT_WARN_LEVEL.search(body):
                    has_warn = True
                    continue
                level = LINT_LEVEL.search(body)
                reason = REASON.search(body)
                reason_text = reason.group(1) if reason else None
                where = f"{rel}:{line}"
                if inner and path == lib_rs and is_cfg_test and level and level.group(1) == "allow" and reason_text == TESTS_REASON:
                    continue
                if level and level.group(1) == "expect" and not is_cfg_test:
                    if not reason_text or not reason_text.strip():
                        problems.append(
                            f"{where}: #[expect(clippy::let_underscore_must_use)] without a reason"
                        )
                    expect_count += 1
                else:
                    problems.append(
                        f"{where}: allows clippy::let_underscore_must_use: handle the send/must_use result instead"
                    )

            allowed = expect_allowed.get(rel, 0)
            if expect_count > allowed:
                problems.append(
                    f"{rel}: has {expect_count} `#[expect(clippy::let_underscore_must_use)]` "
                    f"(allowed {allowed}): handle the Result instead of adding new legacy debt"
                )
            elif expect_count < allowed:
                problems.append(
                    f"{rel}: `#[expect(clippy::let_underscore_must_use)]` dropped to {expect_count} "
                    f"(listed {allowed}): lower or remove its entry in LET_UNDERSCORE_EXPECT_ALLOWED"
                )

        if not has_warn:
            problems.append(
                f"crates/{crate}/src/lib.rs: boundary crate must enable `#![warn(clippy::let_underscore_must_use)]`"
            )

    for rel, allowed in sorted(expect_allowed.items()):
        if rel not in seen_files and allowed > 0:
            problems.append(
                f"{rel}: listed in LET_UNDERSCORE_EXPECT_ALLOWED ({allowed}) but file does not exist: remove it"
            )

    return problems


# --- Browser unbounded channels, cross-process channels, and BadMessage -------

# Shrink-only per-file count of unbounded channels in non-test `BROWSER_SIDE`
# code (`crossbeam_channel::unbounded()`, `tokio::sync::mpsc::unbounded_channel()`,
# `std::sync::mpsc::channel()`). New browser-side queues must be bounded.
BROWSER_UNBOUNDED_CHANNELS_ALLOWED = {
    "crates/browser/src/content_settings.rs": 1,
    "crates/browser/src/font_data_service.rs": 1,
    # Viz's queue within the browser's process, as Chromium's pipes to it.
    "crates/browser/src/gpu_host.rs": 1,
    "crates/browser/src/render_process_host.rs": 1,
    "crates/net/src/cookies/sqlite_persistent_cookie_store.rs": 1,
    "crates/net/src/http_cache/sql_store.rs": 1,
    "crates/net/src/lib.rs": 2,
    "crates/net/src/websocket.rs": 1,
    "crates/shell/src/devtools_http_handler.rs": 1,
    "crates/shell/src/devtools_pipe_handler.rs": 5,
    "crates/shell/src/headless.rs": 2,
    "crates/shell/src/window.rs": 1,
    "crates/shell/src/windowless.rs": 5,
    "crates/viz/src/thread.rs": 2,
    # Viz's queue in the GPU process, which only the browser sends to.
    "crates/viz/src/viz_main.rs": 1,
    "crates/viz/src/wgpu_renderer.rs": 1,
}

# Matches zero-argument unbounded channel constructors (never matches bounded
# `tokio::sync::mpsc::channel(capacity)`, `crossbeam_channel::bounded(cap)`,
# `oneshot::channel()`, or `renderer::channel()`).
UNBOUNDED_CHANNEL_CALL = re.compile(
    r"(?<![.\w:])(?:(?:crossbeam_channel|tokio::sync::mpsc|mpsc)::)?(?:unbounded_channel|unbounded)\s*(?:::<[^>]*>)?\s*\(\s*\)"
    r"|(?<![.\w:])(?:std::sync::mpsc|mpsc)::channel\s*(?:::<[^>]*>)?\s*\(\s*\)"
)

# Known cross-process channel / endpoint creation sites outside `crates/ipc/`.
# New cross-process channels must go through review and be registered here.
CROSS_PROCESS_CHANNELS_ALLOWED = {
    # A renderer's sound has a channel of its own, so that it waits for nothing
    # else that is on its way: the browser's end, and the thread that reads them.
    "crates/browser/src/audio_service.rs": 2,
    "crates/browser/src/child_process_launcher.rs": 2,
    # The GPU process's channel, served by the browser's IO thread.
    "crates/browser/src/gpu_host.rs": 1,
    "crates/browser/src/render_process_host.rs": 2,
    # The renderer's end of its sound's channel, and the thread that answers it.
    "crates/renderer/src/audio_output.rs": 2,
    # The channel to the browser and its IO thread.
    "crates/renderer/src/child_process.rs": 2,
    # The renderer's and the GPU process's ends.
    "crates/shell/src/lib.rs": 2,
    # The GPU process's end and its IO thread.
    "crates/viz/src/viz_main.rs": 2,
}

CROSS_PROCESS_CHANNEL_CALL = re.compile(
    r"\b(?:(?:ipc::)?endpoint::endpoint|ipc::platform::(?:spawn_handing|spawn_in|spawn_reading_errors|inherited|Channel::pair)|Channel::pair|IoLoop::new)\s*\("
)

# Shrink-only count of `BadMessageGuard::LegacyPending` entries in
# `crates/browser/src/bad_message.rs` (excluding its `#[cfg(test)]` module).
BAD_MESSAGE_LEGACY_PENDING_ALLOWED = 0


def browser_unbounded_channel_problems(
    root: Path = ROOT,
    *,
    crates: set[str] = BROWSER_SIDE,
    allowed_counts: dict[str, int] = BROWSER_UNBOUNDED_CHANNELS_ALLOWED,
) -> list[str]:
    """Ratchets unbounded channels in non-test `BROWSER_SIDE` code."""
    problems: list[str] = []
    seen_files: set[str] = set()
    for crate in sorted(crates):
        src_dir = root / "crates" / crate / "src"
        if not src_dir.is_dir():
            continue
        for path in sorted(src_dir.rglob("*.rs")):
            rel = path.relative_to(root).as_posix()
            seen_files.add(rel)
            text = strip_cfg_test_modules(path.read_text(encoding="utf-8"))
            count = 0
            for line in text.splitlines():
                code = line.split("//", 1)[0]
                count += len(UNBOUNDED_CHANNEL_CALL.findall(code))
            allowed = allowed_counts.get(rel, 0)
            if count > allowed:
                problems.append(
                    f"{rel}: has {count} unbounded browser-side channels (allowed {allowed}): "
                    "use a bounded channel (`crossbeam_channel::bounded` or `tokio::sync::mpsc::channel(cap)`)"
                )
            elif count < allowed:
                problems.append(
                    f"{rel}: unbounded channels dropped to {count} (listed {allowed}): "
                    "lower or remove its entry in BROWSER_UNBOUNDED_CHANNELS_ALLOWED"
                )
    for rel, allowed in sorted(allowed_counts.items()):
        if rel not in seen_files and allowed > 0:
            problems.append(
                f"{rel}: listed in BROWSER_UNBOUNDED_CHANNELS_ALLOWED ({allowed}) but file does not exist: remove it"
            )
    return problems


def cross_process_channel_problems(
    root: Path = ROOT,
    *,
    allowed_counts: dict[str, int] = CROSS_PROCESS_CHANNELS_ALLOWED,
) -> list[str]:
    """Locks cross-process IPC channel / endpoint creation sites outside `crates/ipc/`."""
    problems: list[str] = []
    seen_files: set[str] = set()
    crates_dir = root / "crates"
    if not crates_dir.is_dir():
        return problems
    for path in sorted(crates_dir.glob("*/src/**/*.rs")):
        rel = path.relative_to(root).as_posix()
        if rel.startswith("crates/ipc/"):
            continue
        seen_files.add(rel)
        text = strip_cfg_test_modules(path.read_text(encoding="utf-8"))
        count = 0
        for line in text.splitlines():
            code = line.split("//", 1)[0]
            count += len(CROSS_PROCESS_CHANNEL_CALL.findall(code))
        allowed = allowed_counts.get(rel, 0)
        if count > allowed:
            problems.append(
                f"{rel}: has {count} cross-process channel creation sites (allowed {allowed}): "
                "reuse the existing control channel or register in CROSS_PROCESS_CHANNELS_ALLOWED"
            )
        elif count < allowed:
            problems.append(
                f"{rel}: cross-process channel sites dropped to {count} (listed {allowed}): "
                "lower or remove its entry in CROSS_PROCESS_CHANNELS_ALLOWED"
            )
    for rel, allowed in sorted(allowed_counts.items()):
        if rel not in seen_files and allowed > 0:
            problems.append(
                f"{rel}: listed in CROSS_PROCESS_CHANNELS_ALLOWED ({allowed}) but file does not exist: remove it"
            )
    return problems


def bad_message_legacy_problems(
    root: Path = ROOT,
    *,
    allowed: int = BAD_MESSAGE_LEGACY_PENDING_ALLOWED,
) -> list[str]:
    """Ratchets `BadMessageGuard::LegacyPending` entries in `crates/browser/src/bad_message.rs`."""
    rel = "crates/browser/src/bad_message.rs"
    path = root / rel
    if not path.is_file():
        return []
    text = strip_cfg_test_modules(path.read_text(encoding="utf-8"))
    count = 0
    for line in text.splitlines():
        code = line.split("//", 1)[0]
        count += len(re.findall(r"\bBadMessageGuard::LegacyPending\b", code))
    if count > allowed:
        return [
            f"{rel}: has {count} `BadMessageGuard::LegacyPending` entries (allowed {allowed}): "
            "new BadMessageReason variants must be SenderChecked or CompromisedOnly"
        ]
    if count < allowed:
        return [
            f"{rel}: `BadMessageGuard::LegacyPending` dropped to {count} (listed {allowed}): "
            "lower BAD_MESSAGE_LEGACY_PENDING_ALLOWED"
        ]
    return []


# --- Concise @boundary annotations on non-default root messages ---------------

PROTOCOL_ROOT_MESSAGE_ENUMS = (
    ("crates/protocol/src/renderer.rs", "RendererMsg", "Browser -> Renderer"),
    ("crates/protocol/src/renderer.rs", "CompositorMsg", "Browser/Viz -> Compositor"),
    ("crates/protocol/src/renderer.rs", "RendererHostMsg", "Renderer -> Browser"),
    ("crates/protocol/src/viz.rs", "CompositorFrameSinkMsg", "Compositor -> Viz"),
    ("crates/protocol/src/viz.rs", "VizHostMsg", "Viz -> Browser"),
    ("crates/protocol/src/gpu_channel.rs", "ToGpu", "Browser -> GPU process"),
    ("crates/protocol/src/frame_sink_channel.rs", "FromBrowser", "Browser -> Renderer (Viz's way)"),
    ("crates/protocol/src/video_decoder.rs", "VideoDecoderMsg", "Renderer -> GPU process (video)"),
    ("crates/protocol/src/video_decoder.rs", "VideoDecoderClientMsg", "GPU process -> Renderer (video)"),
    ("crates/protocol/src/gpu_raster.rs", "GpuRasterMsg", "Renderer -> GPU process (tiles)"),
    ("crates/protocol/src/gpu_raster.rs", "GpuRasterClientMsg", "GPU process -> Renderer (tiles)"),
    ("crates/protocol/src/webgl.rs", "WebGlMsg", "Renderer -> GPU process (WebGL)"),
    ("crates/protocol/src/webgl.rs", "WebGlClientMsg", "GPU process -> Renderer (WebGL)"),
    ("crates/protocol/src/indexed_db.rs", "IdbHostRequest", "Renderer -> Browser (IndexedDB)"),
    ("crates/protocol/src/indexed_db.rs", "IdbClientEvent", "Browser -> Renderer (IndexedDB)"),
    ("crates/protocol/src/audio.rs", "AudioHostRequest", "Renderer -> Browser (audio)"),
    ("crates/protocol/src/audio.rs", "AudioClientEvent", "Browser -> Renderer (audio)"),
    ("crates/protocol/src/blob.rs", "BlobHostRequest", "Renderer -> Browser (Blob)"),
    ("crates/protocol/src/blob.rs", "BlobClientEvent", "Browser -> Renderer (Blob)"),
    ("crates/protocol/src/websocket.rs", "WebSocketHostRequest", "Renderer -> Browser (WebSocket)"),
    ("crates/protocol/src/websocket.rs", "WebSocketClientEvent", "Browser -> Renderer (WebSocket)"),
    ("crates/protocol/src/broadcast_channel.rs", "BroadcastChannelHostRequest", "Renderer -> Browser (BroadcastChannel)"),
    ("crates/protocol/src/broadcast_channel.rs", "BroadcastChannelEvent", "Browser -> Renderer (BroadcastChannel)"),
    ("crates/protocol/src/webdriver.rs", "WebDriverCommand", "Browser -> Renderer (WebDriver)"),
)

BOUNDARY_ANNOTATION_KEYS = frozenset({"size", "reply", "retain", "auth"})


def parse_enum_variants(text: str, enum_name: str) -> list[dict]:
    """Parses top-level variants of `pub enum <enum_name>` from `text`."""
    m = re.search(rf"(?m)^\s*pub\s+enum\s+{enum_name}\s*\{{", text)
    if not m:
        return []
    i = m.end()
    depth = 1
    while i < len(text) and depth > 0:
        if text[i] == "{":
            depth += 1
        elif text[i] == "}":
            depth -= 1
        i += 1
    body = text[m.end() : i - 1]
    start_line = text[: m.end()].count("\n") + 1

    variants: list[dict] = []
    lines = body.splitlines()
    brace_depth = 0
    cur_doc: list[str] = []
    cur_lines: list[str] = []
    cur_name: str | None = None
    cur_line = 0
    for idx, line in enumerate(lines):
        ln = start_line + idx
        s = line.strip()
        if brace_depth == 0:
            if cur_name is None:
                if s.startswith("///"):
                    cur_doc.append(s[3:].strip())
                    continue
                if s.startswith("//") or not s or s.startswith("#["):
                    continue
                vm = re.match(r"([A-Z]\w*)\b", s)
                if vm:
                    cur_name = vm.group(1)
                    cur_line = ln
                    cur_lines = [line]
                    brace_depth += line.count("{") + line.count("(") - line.count("}") - line.count(")")
                    if brace_depth == 0 and s.endswith(","):
                        variants.append({
                            "name": cur_name,
                            "line": cur_line,
                            "doc": list(cur_doc),
                            "body": "\n".join(cur_lines),
                        })
                        cur_doc, cur_lines, cur_name = [], [], None
            else:
                cur_lines.append(line)
                brace_depth += line.count("{") + line.count("(") - line.count("}") - line.count(")")
                if brace_depth == 0 and s.endswith(","):
                    variants.append({
                        "name": cur_name,
                        "line": cur_line,
                        "doc": list(cur_doc),
                        "body": "\n".join(cur_lines),
                    })
                    cur_doc, cur_lines, cur_name = [], [], None
        else:
            cur_lines.append(line)
            brace_depth += line.count("{") + line.count("(") - line.count("}") - line.count(")")
            if brace_depth == 0 and s.endswith(","):
                variants.append({
                    "name": cur_name,
                    "line": cur_line,
                    "doc": list(cur_doc),
                    "body": "\n".join(cur_lines),
                })
                cur_doc, cur_lines, cur_name = [], [], None
    if cur_name is not None:
        variants.append({
            "name": cur_name,
            "line": cur_line,
            "doc": list(cur_doc),
            "body": "\n".join(cur_lines),
        })
    return variants


def parse_boundary_tags(doc_lines: list[str]) -> tuple[dict[str, str] | None, list[str]]:
    """Parses `/// @boundary key=value; ...` lines from a variant's doc comments."""
    ann_lines = [line[len("@boundary") :].strip() for line in doc_lines if line.startswith("@boundary")]
    if not ann_lines:
        return None, []
    errors: list[str] = []
    if len(ann_lines) > 1:
        errors.append("multiple `@boundary` lines on one variant")
    tags: dict[str, str] = {}
    for part in ann_lines[0].split(";"):
        part = part.strip()
        if not part:
            continue
        if "=" not in part:
            errors.append(f"malformed `@boundary` entry `{part}` (expected `key=value`)")
            continue
        key, val = (p.strip() for p in part.split("=", 1))
        if key not in BOUNDARY_ANNOTATION_KEYS:
            errors.append(f"unknown `@boundary` key `{key}` (expected one of {', '.join(sorted(BOUNDARY_ANNOTATION_KEYS))})")
        elif not val:
            errors.append(f"empty value for `@boundary` key `{key}`")
        else:
            tags[key] = val
    return tags, errors


def protocol_boundary_annotation_problems(
    root: Path = ROOT,
    *,
    root_enums: tuple[tuple[str, str, str], ...] = PROTOCOL_ROOT_MESSAGE_ENUMS,
) -> list[str]:
    """Ensures every non-default cross-process message variant (variable-length,
    carrying `request_id`, or carrying an IPC pipe/file handle) carries a valid
    concise `/// @boundary ...` annotation."""
    problems: list[str] = []
    cache: dict[str, str] = {}
    for rel, enum_name, _direction in root_enums:
        path = root / rel
        if not path.is_file():
            continue
        if rel not in cache:
            cache[rel] = strip_cfg_test_modules(path.read_text(encoding="utf-8"))
        for variant in parse_enum_variants(cache[rel], enum_name):
            name = variant["name"]
            line = variant["line"]
            body = variant["body"]
            where = f"{rel}:{line} ({enum_name}::{name})"

            has_legacy = "legacy_unbounded" in body
            has_bounded = bool(re.search(r"\bBounded(?:String|Vec|BigBuffer|RelayBuffer|Wire)\b", body))
            has_req_id = bool(re.search(r"\brequest_id\s*:", body))
            has_handle = bool(re.search(r"\b(?:Consumer|ReadOnlyFile)\b", body))
            needs_size = has_legacy or has_bounded or has_handle
            needs_ann = needs_size or has_req_id

            tags, parse_errors = parse_boundary_tags(variant["doc"])
            for err in parse_errors:
                problems.append(f"{where}: {err}")
            if needs_ann and tags is None:
                problems.append(
                    f"{where}: non-default message is missing `/// @boundary ...` annotation"
                )
                continue
            if tags is not None:
                if needs_size and "size" not in tags:
                    problems.append(f"{where}: `@boundary` is missing `size=...`")
                if has_req_id and "reply" not in tags:
                    problems.append(f"{where}: `@boundary` is missing `reply=...`")
    return problems


def sync_call_list_problems(
    root: Path = ROOT,
    *,
    rel: str = "crates/protocol/src/renderer.rs",
    enum_name: str = "RendererHostMsg",
    function: str = "sync_request_id",
) -> list[str]:
    """The renderer's sync calls, listed in code (`RendererHostMsg::sync_request_id`,
    what speaks for a renderer registers its answer by), are the variants whose
    `@boundary` names a `(sync)` reply: no more, no fewer."""
    path = root / rel
    if not path.is_file():
        return []
    text = strip_cfg_test_modules(path.read_text(encoding="utf-8"))
    annotated = set()
    for variant in parse_enum_variants(text, enum_name):
        tags, _ = parse_boundary_tags(variant["doc"])
        if tags is not None and tags.get("reply", "").endswith("(sync)"):
            annotated.add(variant["name"])
    m = re.search(rf"\bfn\s+{function}\s*\(", text)
    if m is None:
        return [f"{rel}: `{enum_name}::{function}` lists the sync calls, and isn't there"] if annotated else []
    start = text.index("{", m.end())
    depth, i = 0, start
    while i < len(text):
        depth += {"{": 1, "}": -1}.get(text[i], 0)
        i += 1
        if depth == 0:
            break
    listed = set(re.findall(r"\bSelf::(\w+)", text[start:i]))
    problems = []
    for name in sorted(annotated - listed):
        problems.append(f"{rel}: `{enum_name}::{name}` has a `(sync)` reply but isn't in `{function}`")
    for name in sorted(listed - annotated):
        problems.append(f"{rel}: `{enum_name}::{name}` is in `{function}` but has no `(sync)` reply")
    return problems


def cmd_boundary(args: argparse.Namespace) -> int:
    """The renderer stays behind the process boundary: its crates don't
    depend on the browser's nor reach Viz but through their frame sink and
    messages, `protocol` has nothing that can't cross a process and no bytes
    but a `BigBuffer` but the exceptions listed, and the renderer's side keeps no state shared by
    every renderer but those listed. The rules are in docs/architecture.md,
    in its section on the process boundary; the exceptions are `PROTOCOL_ALLOWED`,
    `PROTOCOL_BYTES_ALLOWED` and `STATICS_ALLOWED` in this script, each with why. An exception that is
    gone (fixed) fails too, until it is taken off its list."""
    problems = []
    for crate in sorted(RENDERER_SIDE):
        manifest = ROOT / "crates" / crate / "Cargo.toml"
        if not manifest.exists():
            problems.append(f"crates/{crate}: listed on the renderer's side, but there is no such crate")
            continue
        for name, section in sorted(set(dependencies(manifest))):
            if name in BROWSER_SIDE:
                problems.append(f"crates/{crate}/Cargo.toml: `{name}` in [{section}], but {crate} is on the renderer's side")
        for path in sorted((ROOT / "crates" / crate / "src").rglob("*.rs")):
            rel = path.relative_to(ROOT).as_posix()
            for number, line in code_lines(path):
                if m := RENDERER_SIDE_FORBIDDEN.search(line):
                    problems.append(f"{rel}:{number}: `{m.group(0)}` on the renderer's side; see docs/architecture.md, \"process 的邊界\"")

    seen = set()
    for path in sorted((ROOT / "crates" / "protocol" / "src").rglob("*.rs")):
        rel = path.relative_to(ROOT).as_posix()
        allowed = PROTOCOL_ALLOWED.get(rel, {})
        for number, line in enumerate(path.read_text(encoding="utf-8").splitlines(), 1):
            code = line.strip()
            if code.startswith("//") or not PROTOCOL_NOT_SERIALIZABLE.search(code):
                continue
            if code in allowed:
                seen.add((rel, code))
            else:
                problems.append(f"{rel}:{number}: `{code}` can't cross a process; see docs/architecture.md, \"process 的邊界\"")
    for rel, lines in PROTOCOL_ALLOWED.items():
        for code in lines:
            if (rel, code) not in seen:
                problems.append(f"{rel}: allowed `{code}` isn't there any more: take it off PROTOCOL_ALLOWED")

    seen = set()
    for path in sorted((ROOT / "crates" / "protocol" / "src").rglob("*.rs")):
        rel = path.relative_to(ROOT).as_posix()
        if rel in PROTOCOL_BIG_BUFFER:
            continue
        allowed = PROTOCOL_BYTES_ALLOWED.get(rel, {})
        for number, line in enumerate(path.read_text(encoding="utf-8").splitlines(), 1):
            code = line.strip()
            if code.startswith("//") or not PROTOCOL_RAW_BYTES.search(code):
                continue
            if code in allowed:
                seen.add((rel, code))
            else:
                problems.append(f"{rel}:{number}: `{code}`: bytes in a message are a `BigBuffer`; see docs/architecture.md, \"process 的邊界\"")
    for rel, lines in PROTOCOL_BYTES_ALLOWED.items():
        for code in lines:
            if (rel, code) not in seen:
                problems.append(f"{rel}: allowed `{code}` isn't there any more: take it off PROTOCOL_BYTES_ALLOWED")

    found = set()
    for crate in sorted(RENDERER_SIDE):
        for path in sorted((ROOT / "crates" / crate / "src").rglob("*.rs")):
            rel = path.relative_to(ROOT).as_posix()
            for number, line in code_lines(path):
                m = MUTABLE_STATIC.match(line)
                if not m or not INTERIOR_MUTABILITY.search(m.group(2)) and "mut " not in line:
                    continue
                key = (rel, m.group(1))
                found.add(key)
                if key not in STATICS_ALLOWED:
                    problems.append(f"{rel}:{number}: `static {m.group(1)}` is shared by every renderer in the process; see docs/architecture.md, \"process 的邊界\"")
    for key in sorted(set(STATICS_ALLOWED) - found):
        problems.append(f"{key[0]}: allowed `static {key[1]}` isn't there any more: take it off STATICS_ALLOWED")

    problems += protocol_wire_len_problems(ROOT)
    problems += let_underscore_must_use_problems(ROOT)
    problems += browser_unbounded_channel_problems(ROOT)
    problems += cross_process_channel_problems(ROOT)
    problems += bad_message_legacy_problems(ROOT)
    problems += protocol_boundary_annotation_problems(ROOT)
    problems += sync_call_list_problems(ROOT)

    for problem in problems:
        print(problem)
    if problems:
        return 1
    print("the renderer keeps to the process boundary (but for the listed exceptions)")
    return 0


# --- Tests --------------------------------------------------------------------

# Integration tests that are binaries of their own, and why. The others are
# modules of their crate's one test binary, `tests/it/`: cargo makes each
# file right under `tests/` a binary, and a change below links every one.
# The ones with `harness = false` in their crate's Cargo.toml (a `main` of
# their own) need no entry.
OWN_TEST_BINARIES = {
    "crates/bindings/tests/cppgc_traced_marking.rs": "V8 flags of its own (--stress-incremental-marking)",
    "crates/bindings/tests/isolate_teardown.rs": "V8 flags of its own (--stress-compaction)",
    "crates/bindings/tests/unified_heap_linear.rs": "V8 flags of its own (--ephemeron-fixpoint-iterations=0)",
    "crates/bindings/tests/unified_heap_marking.rs": "V8 flags of its own (--single-threaded-gc --stress-incremental-marking)",
    "crates/dom_js/tests/marking.rs": "V8 flags of its own (--stress-incremental-marking)",
}


def cmd_tests(args: argparse.Namespace) -> int:
    """Each crate's integration tests are one binary, `tests/it/` (each file
    a module of `tests/it/main.rs`), so that a change below links it once,
    not once per file. A file right under `tests/` is a binary of its own:
    only one with `harness = false` in the crate's Cargo.toml, or one in
    `OWN_TEST_BINARIES` in this script with its reason (V8 flags of its
    own, which V8 takes once per process; or not libtest, as trybuild). And a file in `tests/it/` that
    `main.rs` doesn't declare is never built, so its tests never run."""
    problems = []
    for tests in sorted((ROOT / "crates").glob("*/tests")):
        crate = tests.parent.name
        manifest = (tests.parent / "Cargo.toml").read_text(encoding="utf-8")
        harnessless = set(re.findall(r'\[\[test\]\]\s*\nname\s*=\s*"([^"]+)"\s*\nharness\s*=\s*false', manifest))
        for path in sorted(tests.glob("*.rs")):
            rel = path.relative_to(ROOT).as_posix()
            if path.stem not in harnessless and rel not in OWN_TEST_BINARIES:
                problems.append(
                    f"{rel}: a test binary of its own: make it a module of crates/{crate}/tests/it/ "
                    "(or, if it can't share a process, list it in OWN_TEST_BINARIES with why)"
                )
        main = tests / "it" / "main.rs"
        if main.exists():
            declared = set(re.findall(r"^\s*(?:pub\s+)?mod\s+(\w+)\s*;", main.read_text(encoding="utf-8"), re.M))
            for path in sorted((tests / "it").glob("*.rs")):
                if path.stem != "main" and path.stem not in declared:
                    rel = path.relative_to(ROOT).as_posix()
                    problems.append(f"{rel}: not a module of tests/it/main.rs, so never built: add `mod {path.stem};`")
    for rel in sorted(OWN_TEST_BINARIES):
        if not (ROOT / rel).exists():
            problems.append(f"{rel}: in OWN_TEST_BINARIES but not there any more: take it off")

    for problem in problems:
        print(problem)
    if problems:
        return 1
    print("integration tests are one binary per crate (but for the listed ones)")
    return 0


# --- Numerics -------------------------------------------------------------------

# The lints that make integer arithmetic and casts say what overflow does
# (the rules are in crates/base/README.md).
NUMERIC_LINTS = (
    "arithmetic_side_effects",
    "cast_possible_truncation",
    "cast_sign_loss",
    "cast_possible_wrap",
)
TESTS_REASON = "tests"

ATTRIBUTE_START = re.compile(r"#(!?)\[")
LINT_LEVEL = re.compile(r"\b(allow|expect)\s*\(")
REASON = re.compile(r'\breason\s*=\s*"((?:[^"\\]|\\.)*)"', re.S)


def rust_attributes(text: str):
    """Each attribute in `text` (comments left out): (line, inner, its text
    between the brackets)."""
    code = re.sub(r"//[^\n]*", lambda m: " " * len(m.group(0)), text)
    for match in ATTRIBUTE_START.finditer(code):
        depth, i, in_string = 1, match.end(), False
        while i < len(code) and depth:
            c = code[i]
            if in_string:
                if c == "\\":
                    i += 1
                elif c == '"':
                    in_string = False
            elif c == '"':
                in_string = True
            elif c == "[":
                depth += 1
            elif c == "]":
                depth -= 1
            i += 1
        line = code.count("\n", 0, match.start()) + 1
        yield line, match.group(1) == "!", code[match.end() : i - 1]


def numeric_lints_in(body: str) -> set[str]:
    return {lint for lint in NUMERIC_LINTS if re.search(rf"\bclippy::{lint}\b", body)}


def crate_roots(crate: Path) -> list[Path]:
    """The library's and the binaries' roots."""
    roots = [crate / "src" / "lib.rs", crate / "src" / "main.rs"]
    roots += sorted((crate / "src" / "bin").glob("*.rs"))
    manifest = (crate / "Cargo.toml").read_text(encoding="utf-8")
    roots += [crate / p for p in re.findall(r'^path\s*=\s*"([^"]+\.rs)"', manifest, re.M)]
    return sorted({p for p in roots if p.exists() and "tests" not in p.relative_to(crate).parts})


def test_roots(crate: Path) -> list[Path]:
    """The integration tests' roots: each file right under `tests/`, and each
    `tests/<dir>/main.rs`."""
    tests = crate / "tests"
    return sorted(set(tests.glob("*.rs")) | set(tests.glob("*/main.rs")))


def numerics_problems(root: Path) -> list[str]:
    problems = []
    workspace = (root / "Cargo.toml").read_text(encoding="utf-8")
    lints = re.search(r"^\[workspace\.lints\.clippy\]\n(.*?)(?=^\[|\Z)", workspace, re.M | re.S)
    for lint in NUMERIC_LINTS:
        if not lints or not re.search(rf'^{lint}\s*=\s*"(warn|deny|forbid)"', lints.group(1), re.M):
            problems.append(f'Cargo.toml: [workspace.lints.clippy] must set {lint} = "warn"')

    for crate in sorted(p.parent for p in (root / "crates").glob("*/Cargo.toml")):
        roots = set(crate_roots(crate))
        tests = set(test_roots(crate))
        for path in sorted(crate.rglob("*.rs")):
            rel = path.relative_to(root).as_posix()
            if "/target/" in f"/{rel}":
                continue
            # What each root must allow: the lints for its tests, a crate's
            # own `cfg(test)` code or its integration tests.
            if path in roots:
                needed = "tests"
            elif path in tests:
                needed = "integration tests"
            else:
                needed = None
            found = False
            for line, inner, body in rust_attributes(path.read_text(encoding="utf-8")):
                lints = numeric_lints_in(body)
                if not lints:
                    continue
                level = LINT_LEVEL.search(body)
                reason = REASON.search(body)
                reason = reason.group(1) if reason else None
                where = f"{rel}:{line}"
                is_cfg_test = re.match(r"\s*cfg_attr\s*\(\s*test\s*,", body) is not None
                if level and level.group(1) == "expect" and not is_cfg_test:
                    if not reason or not reason.strip():
                        problems.append(f"{where}: #[expect] without a reason: say why it can't overflow")
                    continue
                fits = inner and reason == TESTS_REASON and (
                    (needed == "tests" and is_cfg_test) or (needed == "integration tests" and not is_cfg_test)
                )
                if not fits:
                    problems.append(
                        f"{where}: allows {', '.join(sorted(lints))}: write what overflow does "
                        '(crates/base/README.md), or #[expect(..., reason = "why it can\'t")]'
                    )
                    continue
                missing = set(NUMERIC_LINTS) - lints
                if missing:
                    problems.append(f"{where}: also allow {', '.join(sorted(missing))}")
                found = True
            if needed and not found:
                if needed == "tests":
                    want = f'#![cfg_attr(test, allow(<the lints>, reason = "{TESTS_REASON}"))]'
                else:
                    want = f'#![allow(<the lints>, reason = "{TESTS_REASON}")]'
                problems.append(f"{rel}: a {'crate' if path in roots else 'test'} root needs {want}")
    return problems


# A TLA+ model's line naming the Rust it describes, and that file's SHA-256
# when the model was last read against it.
TLA_DESCRIBES = re.compile(r"^\\\* describes (\S+) sha256:([0-9a-f]{64})$", re.M)


def tla_fingerprint_problems(root: Path = ROOT, *, update: bool = False) -> list[str]:
    """Each `crates/*/tla/*.tla` model's `\\* describes <path> sha256:<hex>`
    lines against the files as they are: one that changed is a protocol the
    model may no longer describe. With `update`, writes them as they are."""
    problems: list[str] = []
    for model in sorted(root.glob("crates/*/tla/*.tla")):
        rel = model.relative_to(root).as_posix()
        text = model.read_text(encoding="utf-8")

        def checked(m: re.Match) -> str:
            described = root / m.group(1)
            if not described.is_file():
                problems.append(f"{rel}: describes {m.group(1)}, which isn't there")
                return m.group(0)
            digest = hashlib.sha256(described.read_bytes()).hexdigest()
            if digest == m.group(2):
                return m.group(0)
            if update:
                return f"\\* describes {m.group(1)} sha256:{digest}"
            problems.append(
                f"{rel}: {m.group(1)} changed since the model was read against it: read the model "
                f"again (change it if the protocol did), then `python3 scripts/sanity.py tla --update`"
            )
            return m.group(0)

        new = TLA_DESCRIBES.sub(checked, text)
        if update and new != text:
            with open(model, "w", encoding="utf-8", newline="\n") as f:
                f.write(new)
    return problems


def cmd_tla(args: argparse.Namespace) -> int:
    """A TLA+ model (`crates/*/tla/*.tla`) names the Rust files it describes
    with their SHA-256 (`\\* describes <path> sha256:<hex>`), as they were when
    the model was last read against them: a file that changed since fails,
    until the model is read again (and changed, if the protocol did) and
    `--update` writes the files' SHA-256 as they are. Run the models
    themselves with `python3 scripts/test.py tla`."""
    problems = tla_fingerprint_problems(ROOT, update=args.update)
    for problem in problems:
        print(problem)
    if problems:
        return 1
    print("each TLA+ model was read against the Rust it describes as it is")
    return 0


def cmd_numerics(args: argparse.Namespace) -> int:
    """Integer arithmetic and casts say what overflow does (the rules are in
    crates/base/README.md): the workspace turns on clippy's
    arithmetic_side_effects, cast_possible_truncation, cast_sign_loss and
    cast_possible_wrap. Allowing them takes one of two lines, each at a root
    of its own: a crate root's (a library's or a binary's)
    `#![cfg_attr(test, allow(..., reason = "tests"))]` (its `cfg(test)`
    code), and an integration test root's `#![allow(..., reason =
    "tests")]`. Each root has its line. Anywhere else an exception is
    `#[expect(lint, reason = "...")]` with why it can't overflow: it fails
    once nothing overflows there any more. No crate allows them whole."""
    problems = numerics_problems(ROOT)
    for problem in problems:
        print(problem)
    if problems:
        return 1
    print("integer overflow is spelled out")
    return 0


# --- Docs ---------------------------------------------------------------------

# The documentation docs/README.md governs.
DOC_GLOBS = [
    "README.md",
    "CONTRIBUTING.md",
    "CODE_OF_CONDUCT.md",
    "CLAUDE.md",
    "AGENTS.md",
    ".claude/skills/*/SKILL.md",
    "docs/*.md",
    "rfcs/*.md",
    "rfcs/*/*.md",
    "crates/*/*.md",
    "tests/*/README.md",
    "resources/*/README.md",
]
# Vendored and forked upstream code lives next to the repo, in
# `../third_party` (each project its own repository); its `README.machopo.md`
# files follow the same rules.
THIRD_PARTY = ROOT.parent / "third_party"
# Made there by our tools (`ci.py v8`, `bench.py raster --record`): never in
# a fresh checkout, so the docs may name them although they aren't there.
MADE_HERE = ("rusty_v8_artifacts", "recorded_pages")
# Our forks Cargo fetches as git dependencies: `ci.py fork` checks one out
# there only to work on it, so the docs may name paths in one that isn't.
FORK_CHECKOUTS = ("rusty_v8", "taffy", "vello", "wasmtime")
# Where test results may be counted (docs/README.md, "其他規則"; the
# rules themselves show an example).
COUNTS_ALLOWED = {"rfcs/pre-rfcs/PROGRESS.md", "tests/wpt/README.md", "docs/README.md"}
# ...and every RFC's progress.md (`rfcs/<rfc>/progress.md`).
TOP_DIRS = ("crates/", "tests/", "docs/", "rfcs/", "scripts/", "resources/", "../third_party/")

MONTH_DATE = re.compile(
    r"\b(?:Jan|Feb|Mar|Apr|May|Jun|Jul|Aug|Sep|Oct|Nov|Dec)[a-z]*\.? \d{1,2}, \d{4}\b"
)
TEST_COUNT = re.compile(
    r"\d+ 個(?:測試|reftest|WPT reftest)?(?:全部)?(?:通過|失敗)"
    r"|\d+ (?:tests? )?(?:passed|failed)\b"
    r"|(?:reftest|測試) ?共 ?\d+ 個"
)
# Code comments explain themselves instead of citing the docs; `rfcs/` and
# the MVP's documents are the RFC citation check's.
DOC_CITATION = re.compile(r"\bdocs/\S+")
# RFCs are cited only from `rfcs/`: an RFC is deferred, split, rescoped and
# rewritten when it's done, and every file that names it (or what it will
# do) goes stale with it. Elsewhere a file says what is and why. machopo's RFCs
# are numbered with a leading zero, IETF's (`RFC 4648`) aren't; `P0` to
# `P4` (`P3.1`) are the MVP's stages.
RFC_CITATION = re.compile(
    r"\bRFC[ -]?0\d{3}\b"
    r"|(?<![\w/.-])rfcs/[\w./-]*"
    r"|pre-rfcs"
    r"|\b(?:MVP|PROGRESS)\.md\b"
    r"|(?<![A-Za-z0-9_])P[0-4](?:\.\d+)?(?![A-Za-z0-9_])"
)
# The files about the process and where to find things may point at the
# RFC directory, never at one RFC.
RFC_POINTERS_ALLOWED = {
    "CLAUDE.md",
    "AGENTS.md",
    ".claude/skills/machopo-rfc-workflow/SKILL.md",
    "docs/README.md",
    "README.md",
}
RFC_POINTERS = {"rfcs/", "rfcs/README.md", "rfcs/0000-template/", "rfcs/pre-rfcs/"}
# Kept as upstream wrote them (saved sites), and this script, which has to
# name the paths under `rfcs/` it reads.
RFC_CITATION_EXCLUDED = ("rfcs/", "tests/sites/", "scripts/sanity.py")
# wptrunner's expectations: their section headings are WPT's test and
# subtest names (`P3` can be a color space's), the rest is ours.
WPT_METADATA = "tests/wpt/metadata/"
CODE_SPAN = re.compile(r"`([^`\n]+)`")
CARGO_TEST = re.compile(r"cargo test( [^`]*)")
# `FILE.md` ...的「TITLE」, and 見「TITLE」 for a section of the same file.
FILE_SECTION = re.compile(r"`([\w./-]+\.md)`[^「」`。\n]{0,12}?的「([^」]+)」")
SAME_FILE_SECTION = re.compile(r"(?<![`\w])見「([^」]+)」")


def doc_files() -> list[Path]:
    files = {p for g in DOC_GLOBS for p in ROOT.glob(g)}
    files |= set(THIRD_PARTY.glob("*/README.machopo.md"))
    return sorted(p for p in files if "/target/" not in p.as_posix())


def titles(path: Path) -> set[str]:
    """The headings of a Markdown file, and its bold labels (`**Title**`),
    with any leading numbering (`1.3`, `6.`) dropped."""
    text = path.read_text(encoding="utf-8")
    out = set()
    for heading in re.findall(r"^#+\s+(.+?)\s*$", text, re.M):
        heading = heading.rstrip(" ✅")
        out.add(heading)
        out.add(re.sub(r"^[\d.]+\s*", "", heading))
    out.update(re.findall(r"\*\*([^*\n]+?)\*\*", text))
    return {t.strip().rstrip("。：:") for t in out}


def test_targets(crate: str) -> tuple[set[str], set[str]]:
    """A crate's integration tests and binaries, by name."""
    tests = {p.stem for p in (ROOT / "crates" / crate / "tests").glob("*.rs")}
    # A directory with a `main.rs` is a test too (cargo finds both).
    tests |= {p.parent.name for p in (ROOT / "crates" / crate / "tests").glob("*/main.rs")}
    manifest = (ROOT / "crates" / crate / "Cargo.toml").read_text(encoding="utf-8")
    bins = set(re.findall(r'\[\[bin\]\]\s*\nname\s*=\s*"([^"]+)"', manifest))
    tests |= set(re.findall(r'\[\[test\]\]\s*\nname\s*=\s*"([^"]+)"', manifest))
    if (ROOT / "crates" / crate / "src" / "main.rs").exists():
        bins.add(crate)
    return tests, bins


def rfc_citations() -> list[str]:
    """Where a tracked text file outside `rfcs/` cites an RFC or the MVP's
    documents and stages."""
    files = subprocess.run(
        ["git", "ls-files", "-z"], cwd=ROOT, capture_output=True, check=True
    ).stdout.decode("utf-8").split("\0")
    problems = []
    for rel in files:
        if not rel or rel.startswith(RFC_CITATION_EXCLUDED):
            continue
        try:
            data = (ROOT / rel).read_bytes()
            text = data.decode("utf-8")
        except (OSError, UnicodeDecodeError):
            continue
        if "\0" in text:
            continue
        for number, line in enumerate(text.splitlines(), 1):
            if rel.startswith(WPT_METADATA) and line.lstrip().startswith("["):
                continue
            # What a file in base64 happens to spell is no citation.
            line = re.sub(r"[A-Za-z0-9+/]{200,}", "", line)
            for m in RFC_CITATION.finditer(line):
                token = m.group(0).rstrip(".")
                if rel in RFC_POINTERS_ALLOWED and token in RFC_POINTERS:
                    continue
                problems.append(
                    f"{rel}:{number}: cites `{token}`: only `rfcs/` cites RFCs; say what is and why"
                    " (docs/README.md, 「每份文件放什麼」)"
                )
    return problems


def check_cargo_test(args: str) -> list[str]:
    problems = []
    words = args.split()
    crates = [words[i + 1] for i, w in enumerate(words[:-1]) if w == "-p"]
    for crate in crates:
        if not (ROOT / "crates" / crate / "Cargo.toml").exists():
            problems.append(f"no crate `{crate}`")
    if len(crates) != 1 or problems:
        return problems
    tests, bins = test_targets(crates[0])
    for flag, names, kind in (("--test", tests, "test"), ("--bin", bins, "binary")):
        for i, w in enumerate(words[:-1]):
            if w == flag and words[i + 1] not in names:
                problems.append(f"no {kind} `{words[i + 1]}` in `{crates[0]}`")
    # A filter on a crate's one test binary names its module first
    # (`--test it tree::`); a wrong one only runs no test, so check it.
    if "--test" in words and words[words.index("--test") + 1 :][:1] == ["it"]:
        it = ROOT / "crates" / crates[0] / "tests" / "it"
        for w in words:
            module = w.split("::")[0]
            if "::" in w and not ((it / f"{module}.rs").exists() or (it / module / "mod.rs").exists()):
                problems.append(f"no module `{module}` in `{crates[0]}`'s tests/it/")
    return problems


def forks_missing() -> bool:
    """Whether a fork Cargo fetches has no checkout in `../third_party`:
    what the docs cite of one (a path, a `README.machopo.md`'s section)
    can't be checked then."""
    return any(not (THIRD_PARTY / fork).exists() for fork in FORK_CHECKOUTS)


def path_exists(token: str, doc: Path) -> bool:
    token = re.sub(r":\d+(?:-\d+)?$", "", token).rstrip("/")
    bases = [ROOT, doc.parent]
    # A crate's README may name paths in the crate (`tests/common`).
    if doc.parent.parent.name == "crates":
        bases.append(doc.parent)
    for base in bases:
        candidate = base / token
        for name in MADE_HERE:
            made = (THIRD_PARTY / name).resolve()
            if candidate.resolve() == made or made in candidate.resolve().parents:
                return True
        for fork in FORK_CHECKOUTS:
            checkout = (THIRD_PARTY / fork).resolve()
            if not checkout.exists() and (candidate.resolve() == checkout or checkout in candidate.resolve().parents):
                return True
        # A pattern over ../third_party's projects (`*/README.machopo.md`)
        # matches the fork checkouts that aren't there too.
        if "*" in token and forks_missing() and THIRD_PARTY.resolve() in candidate.resolve().parents:
            return True
        if "*" in token:
            if list(base.glob(token)):
                return True
        elif candidate.exists():
            return True
    return False


# The old DOM's crates, deleted once the DOM that replaced them was the
# only one, and the crates renamed then (the DOM's took their names,
# `style` became `style_resolver`), and `sunaba`, moved out to a repository
# of its own (github.com/wusyong/sunaba): an RFC written before that cites their
# files, sections and tests as they were, so those aren't checked in
# `rfcs/`.
GONE_CRATES = (
    "dom", "dom_api", "dom_macros", "dom_js", "dom_wasm", "style",
    "dom_next", "dom_api_next", "dom_api_next_macros", "dom_js_next", "dom_wasm_next", "style_next",
    "sunaba",
)
GONE_CRATE_PATH = re.compile(r"^(?:crates/)?(?:" + "|".join(GONE_CRATES) + r")(?:/|$)")
GONE_CRATE_TEST = re.compile(r"-p (?:" + "|".join(GONE_CRATES) + r")\b")


def cites_gone_crate(rel: str, cited: str) -> bool:
    """Whether `cited` (a path, or a `cargo test`'s arguments), in doc
    `rel`, is a deleted crate's that an RFC may cite as it was."""
    return rel.startswith("rfcs/") and bool(GONE_CRATE_PATH.match(cited) or GONE_CRATE_TEST.search(cited))


def is_historical(rel: str) -> bool:
    """A record of how things were: the MVP's frozen documents, every RFC's
    `progress.md` (the checks run, as they were run then) and a done RFC's
    other documents (its status ✅). The paths and test commands in it are
    as they were then, so they aren't checked: moving or renaming a test
    later doesn't send anyone back to rewrite history."""
    if rel.startswith("rfcs/pre-rfcs/"):
        return True
    parts = rel.split("/")
    if len(parts) != 3 or parts[0] != "rfcs":
        return False
    if parts[2] == "progress.md":
        return True
    readme = ROOT / "rfcs" / parts[1] / "README.md"
    if not readme.exists():
        return False
    status = re.search(r"^- 狀態：(\S+)", readme.read_text(encoding="utf-8"), re.M)
    return bool(status) and status.group(1) == "✅"


def cmd_docs(args: argparse.Namespace) -> int:
    """The mechanical parts of docs/README.md's rules: absolute dates as
    2026-09-30, test counts only in an RFC's progress.md, no `docs/` citations
    in code comments, and that the paths, test commands and
    sections the docs name exist (but for the paths and test commands of
    an RFC's progress.md, a done RFC and `rfcs/pre-rfcs/`, which record how things were). What a doc says about behaviour still
    needs reading. The docs are `DOC_GLOBS` in this script and every
    `README.machopo.md` in `../third_party`; code comments are read in every
    `.rs` under `crates/`.

    RFCs are cited only from `rfcs/`: no other tracked text file names an
    RFC's number (`RFC 0013`), a path under `rfcs/`, or the MVP's documents
    and stages (`P3.1`). `CLAUDE.md`, `docs/README.md` and the root
    `README.md` may point at `rfcs/`, `rfcs/README.md`, `rfcs/0000-template/`
    and `rfcs/pre-rfcs/`. The saved sites and this script
    are left out, and so are the test and subtest names that head the
    sections of wptrunner's expectations."""
    problems = []
    docs = doc_files()
    by_name: dict[str, list[Path]] = {}
    for doc in docs:
        by_name.setdefault(doc.name, []).append(doc)
    for doc in docs:
        rel = Path(os.path.relpath(doc, ROOT)).as_posix()
        text = doc.read_text(encoding="utf-8")
        historical = is_historical(rel)
        for number, line in enumerate(text.splitlines(), 1):
            where = f"{rel}:{number}"
            if m := MONTH_DATE.search(line):
                problems.append(f"{where}: date `{m.group(0)}`: write it as 2026-09-30")
            counts_allowed = rel in COUNTS_ALLOWED or re.fullmatch(r"rfcs/[^/]+/progress\.md", rel)
            if not counts_allowed and (m := TEST_COUNT.search(line)):
                problems.append(f"{where}: test count `{m.group(0)}`: counts go in the RFC's progress.md")
            for span in CODE_SPAN.findall(line):
                if historical:
                    break
                if cites_gone_crate(rel, span):
                    continue
                if span.startswith(TOP_DIRS) and " " not in span and not path_exists(span, doc):
                    problems.append(f"{where}: `{span}` doesn't exist")
                if m := CARGO_TEST.match(span):
                    problems += [f"{where}: `{span}`: {p}" for p in check_cargo_test(m.group(1))]
            for name, title in FILE_SECTION.findall(line):
                if cites_gone_crate(rel, name):
                    continue
                # From the root, or next to the citing doc (an RFC's
                # `README.md` and `details.md` cite each other).
                found = [base / name for base in (ROOT, doc.parent) if (base / name).exists()]
                targets = found or by_name.get(Path(name).name, [])
                # A fork's, whose checkout may be the one that isn't there.
                if not found and Path(name).name == "README.machopo.md" and forks_missing():
                    continue
                if not targets:
                    problems.append(f"{where}: `{name}` isn't a doc")
                elif not any(title.strip() in titles(t) for t in targets):
                    problems.append(f"{where}: no section 「{title}」 in `{name}`")
            for title in SAME_FILE_SECTION.findall(line):
                if title.strip() not in titles(doc):
                    problems.append(f"{where}: no section 「{title}」 in this file")

    for path in sorted((ROOT / "crates").rglob("*.rs")):
        rel = path.relative_to(ROOT).as_posix()
        if "/target/" in f"/{rel}":
            continue
        for number, line in enumerate(path.read_text(encoding="utf-8").splitlines(), 1):
            comment = re.search(r"//.*", line)
            if comment and (m := DOC_CITATION.search(comment.group(0))):
                problems.append(f"{rel}:{number}: comment cites `{m.group(0)}`: explain it in the comment")

    problems += rfc_citations()

    for problem in problems:
        print(problem)
    if problems:
        print(f"{len(problems)} problems")
        return 1
    print(f"{len(docs)} docs follow the mechanical rules")
    return 0


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    sub = parser.add_subparsers(dest="command", required=True, metavar="command")

    def command(name: str, func, help: str) -> argparse.ArgumentParser:
        """A subcommand, described by its function's docstring in its `-h`."""
        parser = sub.add_parser(
            name,
            help=help,
            description=inspect.cleandoc(func.__doc__),
            formatter_class=argparse.RawDescriptionHelpFormatter,
        )
        parser.set_defaults(func=func)
        return parser

    command("unsafe", cmd_unsafe, "check that unsafe stays in bindings, ipc and gc")
    command("deps", cmd_deps, "check that V8 stays in bindings, dom_js and gc_bench")
    command("spans", cmd_spans, "check that machopo's spans are trace_event's, none made when the trace is off")
    command("boundary", cmd_boundary, "check that the renderer keeps to the process boundary (docs/architecture.md)")
    command("tests", cmd_tests, "check that each crate's integration tests are one binary, tests/it/")
    command("numerics", cmd_numerics, "check that integer arithmetic and casts say what overflow does")
    command("docs", cmd_docs, "dates, test counts, paths, test commands and sections in the docs")
    command("tla", cmd_tla, "check that each TLA+ model was read against the Rust it describes as it is").add_argument(
        "--update", action="store_true", help="write the described files' SHA-256 as they are")

    # Every command's own help, so that `sanity.py -h` explains each rule.
    parser.epilog = "\n".join(f"--- {name} ---\n\n{p.format_help()}" for name, p in sub.choices.items())

    args = parser.parse_args()
    return args.func(args)


if __name__ == "__main__":
    sys.exit(main())
