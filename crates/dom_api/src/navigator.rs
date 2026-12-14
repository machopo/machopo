//! `Navigator` (https://html.spec.whatwg.org/#the-navigator-object): what a
//! page learns of the browser, with Chrome's values: its user agent, the
//! browser's (the frame's, `FrameLayout::user_agent`), and the constants
//! Blink's `NavigatorID` and its kin answer. machopo has no language setting,
//! network state or cookies: those are fixed. And its `userActivation`
//! (HTML's `UserActivation`): the window's user activation, read live; its
//! `scheduling` (https://wicg.github.io/is-input-pending/, Blink's
//! `core/frame/scheduling.cc`), whose `isInputPending()` asks the host what
//! the input waiting for the main thread is for (`InputMonitor`); and its
//! `connection` (https://wicg.github.io/netinfo/, Blink's
//! `modules/netinfo`): machopo has no estimate of the network's quality
//! (Chromium's `NetworkQualityEstimator`), so it answers what Chrome does
//! without one, and never fires `change`.

use dom::{
    DomString, EventTargetImpl, MimeType, MimeTypeArray, Navigator, NavigatorUAData, NodeId,
    Plugin, PluginArray, Scheduling, UserActivation, Window,
};
use elise::{Gc, Persistent};

use crate::interfaces::IsInputPendingOptions;
use crate::typed::{DomStr, ScriptHost, UaDataValues};
use crate::{ApiCx, ApiError};

/// What an input event waiting for the main thread is for, as
/// `isInputPending()` tells them apart (Blink's attribution of
/// `PendingUserInput`'s events).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PendingInput {
    /// A key's: the frame with the focus.
    FocusedFrame,
    /// A pointer's: the document the event is aimed at.
    Document(NodeId),
}

/// The input waiting for the main thread (Blink's
/// `ThreadScheduler::GetPendingUserInputInfo`): the host's, counted as the
/// thread that takes the input in hands it over, read when script asks.
pub trait InputMonitor {
    /// What the events waiting are for, each once; a continuous one's (a
    /// move, a wheel) only if `include_continuous`.
    fn pending_input(&self, include_continuous: bool) -> Vec<PendingInput>;
}

pub(crate) fn window_navigator<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, Window>,
) -> Result<Gc<'gc, Navigator>, ApiError> {
    Ok(cx.window_navigator(this))
}

fn string<'gc>(text: impl Into<std::borrow::Cow<'static, str>>) -> Result<DomStr<'gc>, ApiError> {
    Ok(DomStr::fresh(text))
}

pub(crate) fn app_code_name<'gc>(
    _: &ApiCx<'_, 'gc>,
    _: Gc<'gc, Navigator>,
) -> Result<DomStr<'gc>, ApiError> {
    string("Mozilla")
}

pub(crate) fn app_name<'gc>(
    _: &ApiCx<'_, 'gc>,
    _: Gc<'gc, Navigator>,
) -> Result<DomStr<'gc>, ApiError> {
    string("Netscape")
}

/// The user agent past its `Mozilla/` (Blink's `NavigatorID::appVersion`).
pub(crate) fn app_version<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, Navigator>,
) -> Result<DomStr<'gc>, ApiError> {
    let agent = agent(cx, this);
    string(agent.strip_prefix("Mozilla/").unwrap_or(&agent).to_owned())
}

/// What Chrome says on the platform machopo was built for (Blink's
/// `NavigatorBase::platform`): `MacIntel` on every Mac.
pub(crate) fn platform<'gc>(
    _: &ApiCx<'_, 'gc>,
    _: Gc<'gc, Navigator>,
) -> Result<DomStr<'gc>, ApiError> {
    string(if cfg!(target_os = "macos") {
        "MacIntel"
    } else if cfg!(target_os = "windows") {
        "Win32"
    } else if cfg!(target_arch = "aarch64") {
        "Linux aarch64"
    } else {
        "Linux x86_64"
    })
}

pub(crate) fn product<'gc>(
    _: &ApiCx<'_, 'gc>,
    _: Gc<'gc, Navigator>,
) -> Result<DomStr<'gc>, ApiError> {
    string("Gecko")
}

/// Chrome's (HTML's when the navigator compatibility mode is Chrome's).
pub(crate) fn product_sub<'gc>(
    _: &ApiCx<'_, 'gc>,
    _: Gc<'gc, Navigator>,
) -> Result<DomStr<'gc>, ApiError> {
    string("20030107")
}

/// The browser's user agent, the DOM's (`Dom::set_agent`: its host's,
/// the one its requests send; every frame's, a new iframe's `about:blank`
/// too, as Blink's `LocalFrameClient::UserAgent` is there from the
/// frame's start); empty if the host gave none (a test's).
fn agent<'gc>(cx: &ApiCx<'_, 'gc>, _: Gc<'gc, Navigator>) -> String {
    cx.user_agent()
}

pub(crate) fn user_agent<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, Navigator>,
) -> Result<DomStr<'gc>, ApiError> {
    string(agent(cx, this))
}

pub(crate) fn vendor<'gc>(
    _: &ApiCx<'_, 'gc>,
    _: Gc<'gc, Navigator>,
) -> Result<DomStr<'gc>, ApiError> {
    string("Google Inc.")
}

pub(crate) fn vendor_sub<'gc>(
    _: &ApiCx<'_, 'gc>,
    _: Gc<'gc, Navigator>,
) -> Result<DomStr<'gc>, ApiError> {
    string("")
}

/// machopo has no language setting: single-source default shared with HTTP
/// `Accept-Language`.
pub(crate) fn language<'gc>(
    _: &ApiCx<'_, 'gc>,
    _: Gc<'gc, Navigator>,
) -> Result<DomStr<'gc>, ApiError> {
    string(
        site::user_agent::DEFAULT_LANGUAGES
            .first()
            .copied()
            .unwrap_or("en-US"),
    )
}

/// A new array each time (Chrome's is too), from the same single-source
/// default language list as HTTP `Accept-Language`.
pub(crate) fn languages<'gc>(
    _: &ApiCx<'_, 'gc>,
    _: Gc<'gc, Navigator>,
) -> Result<Vec<DomString>, ApiError> {
    Ok(site::user_agent::DEFAULT_LANGUAGES
        .iter()
        .map(|lang| DomString::new(lang))
        .collect())
}

/// machopo isn't told of the network going away.
pub(crate) fn on_line<'gc>(_: &ApiCx<'_, 'gc>, _: Gc<'gc, Navigator>) -> Result<bool, ApiError> {
    Ok(true)
}

/// The machine's logical cores, as Chrome reports them (WebIDL's
/// `unsigned long long`, never past `u32`'s).
pub(crate) fn hardware_concurrency<'gc>(
    _: &ApiCx<'_, 'gc>,
    _: Gc<'gc, Navigator>,
) -> Result<u32, ApiError> {
    Ok(std::thread::available_parallelism()
        .map_or(1, |n| u32::try_from(n.get()).unwrap_or(u32::MAX)))
}

/// Desktop mouse-only input has no simultaneous touch contacts (Pointer Events
/// Level 3 `Navigator.maxTouchPoints`).
pub(crate) fn max_touch_points<'gc>(
    _: &ApiCx<'_, 'gc>,
    _: Gc<'gc, Navigator>,
) -> Result<i32, ApiError> {
    Ok(0)
}

/// WebDriver's webdriver-active flag: whether automation controls the
/// browser, the DOM's (`Dom::set_agent`, Blink's from
/// `--enable-automation`); `false` if the host said nothing.
pub(crate) fn webdriver<'gc>(cx: &ApiCx<'_, 'gc>, _: Gc<'gc, Navigator>) -> Result<bool, ApiError> {
    Ok(cx.webdriver())
}

/// `userActivation`: the same object each time, which the navigator keeps.
pub(crate) fn user_activation<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, Navigator>,
) -> Result<Gc<'gc, UserActivation>, ApiError> {
    Ok(cx.navigator_user_activation(this))
}

/// `hasBeenActive`: the window's sticky activation.
pub(crate) fn has_been_active<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, UserActivation>,
) -> Result<bool, ApiError> {
    Ok(cx.has_sticky_activation(cx.user_activation_window(this)))
}

/// `isActive`: the window's transient activation.
pub(crate) fn is_active<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, UserActivation>,
) -> Result<bool, ApiError> {
    Ok(cx.has_transient_activation(cx.user_activation_window(this)))
}

/// `scheduling`: the same object each time, which the navigator keeps.
pub(crate) fn scheduling<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, Navigator>,
) -> Result<Gc<'gc, Scheduling>, ApiError> {
    Ok(cx.navigator_scheduling(this))
}

/// `isInputPending(options)` (Blink's `Scheduling::isInputPending`):
/// whether an input event waits that this window may know of, a
/// continuous one only if `includeContinuous`; none in a document that
/// isn't fully active.
pub(crate) fn is_input_pending<H: ScriptHost>(
    host: &mut H,
    this: Persistent<Scheduling>,
    options: IsInputPendingOptions,
) -> Result<bool, ApiError> {
    let active = host.read(|cx| {
        crate::history::is_fully_active(
            cx,
            cx.window_document(cx.scheduling_window(this.get(cx.gc))),
        )
    });
    if !active {
        return Ok(false);
    }
    let pending = host.pending_input(options.includeContinuous);
    if pending.is_empty() {
        return Ok(false);
    }
    Ok(host.read(|cx| {
        let document = cx.window_document(cx.scheduling_window(this.get(cx.gc)));
        pending
            .iter()
            .any(|&input| can_access_event(cx, document, input))
    }))
}

/// Blink's `LocalFrame::CanAccessEvent`: a key's if this document is the
/// focused frame's; a pointer's if this document may reach the target's
/// (same origin-domain).
fn can_access_event<'gc>(
    cx: &ApiCx<'_, 'gc>,
    document: dom::NodeRef<'gc>,
    input: PendingInput,
) -> bool {
    match input {
        PendingInput::FocusedFrame => cx.is_focused_frame_document(document),
        PendingInput::Document(target) => cx
            .node_by_id(target)
            .filter(|&target| {
                cx.kind(target) == dom::NodeKind::Document && cx.window_of(target).is_some()
            })
            .is_some_and(|target| crate::frame::same_origin_domain(cx, target, document)),
    }
}

/// `connection`: the same event target each time, which the navigator
/// keeps.
pub(crate) fn connection<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, Navigator>,
) -> Result<Gc<'gc, EventTargetImpl>, ApiError> {
    Ok(cx.navigator_connection(this))
}

/// `effectiveType`: Blink's `EffectiveConnectionTypeToEnum` makes an
/// unknown type `4g`.
pub(crate) fn effective_type<'gc>(
    _: &ApiCx<'_, 'gc>,
    _: Gc<'gc, EventTargetImpl>,
) -> Result<DomStr<'gc>, ApiError> {
    string("4g")
}

/// `rtt`, in ms: Blink's `NetworkStateNotifier::RoundRtt` is 0 without an
/// estimate.
pub(crate) fn rtt<'gc>(_: &ApiCx<'_, 'gc>, _: Gc<'gc, EventTargetImpl>) -> Result<u32, ApiError> {
    Ok(0)
}

/// `downlink`, in Mbit/s: without an estimate Blink's
/// `NetworkStateNotifier::RoundMbps` gives the fastest it reports, 10.
pub(crate) fn downlink<'gc>(
    _: &ApiCx<'_, 'gc>,
    _: Gc<'gc, EventTargetImpl>,
) -> Result<f64, ApiError> {
    Ok(10.0)
}

/// `saveData`: machopo has no Data Saver (Chrome's desktop no longer has it).
pub(crate) fn save_data<'gc>(
    _: &ApiCx<'_, 'gc>,
    _: Gc<'gc, EventTargetImpl>,
) -> Result<bool, ApiError> {
    Ok(false)
}

/// `navigator.userAgentData`: `[SameObject]`, shared by `Navigator` and
/// `WorkerNavigator` in secure contexts (WICG UA-CH).
pub(crate) fn navigator_user_agent_data<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, Navigator>,
) -> Result<Gc<'gc, NavigatorUAData>, ApiError> {
    Ok(cx.navigator_user_agent_data(this))
}

/// `NavigatorUAData.brands`: low-entropy brand list aligned with `Sec-CH-UA`.
pub(crate) fn ua_data_brands<'gc>(
    _: &ApiCx<'_, 'gc>,
    _: Gc<'gc, NavigatorUAData>,
) -> Result<Vec<site::user_agent::BrandVersion>, ApiError> {
    Ok(site::user_agent::UserAgentMetadata::default_for_platform().brands)
}

/// `NavigatorUAData.mobile`: aligned with `Sec-CH-UA-Mobile`.
pub(crate) fn ua_data_mobile<'gc>(
    _: &ApiCx<'_, 'gc>,
    _: Gc<'gc, NavigatorUAData>,
) -> Result<bool, ApiError> {
    Ok(site::user_agent::UserAgentMetadata::default_for_platform().mobile)
}

/// `NavigatorUAData.platform`: aligned with `Sec-CH-UA-Platform`.
pub(crate) fn ua_data_platform<'gc>(
    _: &ApiCx<'_, 'gc>,
    _: Gc<'gc, NavigatorUAData>,
) -> Result<DomStr<'gc>, ApiError> {
    string(site::user_agent::UserAgentMetadata::default_for_platform().platform)
}

/// `NavigatorUAData.toJSON()`: returns `{ brands, mobile, platform }`.
pub(crate) fn ua_data_to_json<'gc>(
    _: &ApiCx<'_, 'gc>,
    _: Gc<'gc, NavigatorUAData>,
) -> Result<UaDataValues, ApiError> {
    let meta = site::user_agent::UserAgentMetadata::default_for_platform();
    Ok(UaDataValues::low_entropy(&meta))
}

/// `NavigatorUAData.getHighEntropyValues(hints)` (WICG UA-CH §6.1, Blink's
/// `NavigatorUAData::getHighEntropyValues`): always includes the low-entropy
/// triple, and populates requested high-entropy keys when allowed by the
/// `ch-ua-high-entropy-values` Permissions Policy feature.
pub(crate) fn ua_data_get_high_entropy_values<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, NavigatorUAData>,
    hints: &[String],
) -> Result<UaDataValues, ApiError> {
    let meta = site::user_agent::UserAgentMetadata::default_for_platform();
    let high_entropy_allowed = cx.user_agent_data_window(this).is_none_or(|window| {
        let doc = cx.window_document(window);
        cx.document_allows_feature(doc, site::PermissionsPolicyFeature::ChUaHighEntropyValues)
    });
    let mut out = UaDataValues::low_entropy(&meta);
    if high_entropy_allowed {
        for hint in hints {
            match hint.as_str() {
                "architecture" => out.architecture = Some(meta.architecture.clone()),
                "bitness" => out.bitness = Some(meta.bitness.clone()),
                "formFactors" => out.form_factors = Some(meta.form_factors.clone()),
                "fullVersionList" => out.full_version_list = Some(meta.full_version_list.clone()),
                "model" => out.model = Some(meta.model.clone()),
                "platformVersion" => out.platform_version = Some(meta.platform_version.clone()),
                "uaFullVersion" => out.ua_full_version = Some(meta.full_version.clone()),
                "wow64" => out.wow64 = Some(meta.wow64),
                _ => {}
            }
        }
    }
    Ok(out)
}

/// HTML §8.9.1.5 hard-coded PDF viewer plugin names (Blink's `DOMPluginArray`).
const PDF_PLUGIN_NAMES: [&str; 5] = [
    "PDF Viewer",
    "Chrome PDF Viewer",
    "Chromium PDF Viewer",
    "Microsoft Edge PDF Viewer",
    "WebKit built-in PDF",
];

/// HTML §8.9.1.5 hard-coded PDF viewer MIME types (Blink's `DOMMimeTypeArray`).
const PDF_MIME_TYPES: [&str; 2] = ["application/pdf", "text/pdf"];

const PDF_DESCRIPTION: &str = "Portable Document Format";
const PDF_PLUGIN_FILENAME: &str = "internal-pdf-viewer";
const PDF_MIME_SUFFIXES: &str = "pdf";

/// `navigator.plugins`: `[SameObject]` `PluginArray` (HTML §8.9.1.5).
pub(crate) fn plugins<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, Navigator>,
) -> Result<Gc<'gc, PluginArray>, ApiError> {
    Ok(cx.navigator_plugins(this))
}

/// `navigator.mimeTypes`: `[SameObject]` `MimeTypeArray` (HTML §8.9.1.5).
pub(crate) fn mime_types<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, Navigator>,
) -> Result<Gc<'gc, MimeTypeArray>, ApiError> {
    Ok(cx.navigator_mime_types(this))
}

/// `navigator.pdfViewerEnabled`: matches desktop Chrome/Firefox/Safari (`true`)
/// so the five standard PDF viewer `Plugin` entries and two PDF `MimeType`
/// entries are exposed per HTML §8.9.1.5.
pub(crate) fn pdf_viewer_enabled<'gc>(
    _: &ApiCx<'_, 'gc>,
    _: Gc<'gc, Navigator>,
) -> Result<bool, ApiError> {
    Ok(true)
}

/// `navigator.javaEnabled()`: always `false` per HTML §8.9.1.5.
pub(crate) fn java_enabled<'gc>(
    _: &ApiCx<'_, 'gc>,
    _: Gc<'gc, Navigator>,
) -> Result<bool, ApiError> {
    Ok(false)
}

/// `PluginArray.refresh()`: no-op per HTML §8.9.1.5.
pub(crate) fn plugin_array_refresh<'gc>(
    _: &ApiCx<'_, 'gc>,
    _: Gc<'gc, PluginArray>,
) -> Result<(), ApiError> {
    Ok(())
}

pub(crate) fn plugin_array_length<'gc>(
    _: &ApiCx<'_, 'gc>,
    _: Gc<'gc, PluginArray>,
) -> Result<u32, ApiError> {
    const { assert!(PDF_PLUGIN_NAMES.len() == 5) };
    Ok(5)
}

pub(crate) fn plugin_array_item<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, PluginArray>,
    index: u32,
) -> Result<Option<Gc<'gc, Plugin>>, ApiError> {
    Ok(u8::try_from(index)
        .ok()
        .and_then(|i| cx.plugin_array_item(this, i)))
}

pub(crate) fn plugin_array_named_item<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, PluginArray>,
    name: &str,
) -> Result<Option<Gc<'gc, Plugin>>, ApiError> {
    let Some(pos) = PDF_PLUGIN_NAMES.iter().position(|&entry| entry == name) else {
        return Ok(None);
    };
    Ok(u8::try_from(pos)
        .ok()
        .and_then(|i| cx.plugin_array_item(this, i)))
}

pub(crate) fn mime_type_array_length<'gc>(
    _: &ApiCx<'_, 'gc>,
    _: Gc<'gc, MimeTypeArray>,
) -> Result<u32, ApiError> {
    const { assert!(PDF_MIME_TYPES.len() == 2) };
    Ok(2)
}

pub(crate) fn mime_type_array_item<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, MimeTypeArray>,
    index: u32,
) -> Result<Option<Gc<'gc, MimeType>>, ApiError> {
    Ok(u8::try_from(index)
        .ok()
        .and_then(|i| cx.mime_type_array_item(this, i)))
}

pub(crate) fn mime_type_array_named_item<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, MimeTypeArray>,
    name: &str,
) -> Result<Option<Gc<'gc, MimeType>>, ApiError> {
    let Some(pos) = PDF_MIME_TYPES.iter().position(|&entry| entry == name) else {
        return Ok(None);
    };
    Ok(u8::try_from(pos)
        .ok()
        .and_then(|i| cx.mime_type_array_item(this, i)))
}

pub(crate) fn plugin_name<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, Plugin>,
) -> Result<DomStr<'gc>, ApiError> {
    let name = PDF_PLUGIN_NAMES
        .get(usize::from(cx.plugin_index(this)))
        .copied()
        .unwrap_or("");
    string(name)
}

pub(crate) fn plugin_description<'gc>(
    _: &ApiCx<'_, 'gc>,
    _: Gc<'gc, Plugin>,
) -> Result<DomStr<'gc>, ApiError> {
    string(PDF_DESCRIPTION)
}

pub(crate) fn plugin_filename<'gc>(
    _: &ApiCx<'_, 'gc>,
    _: Gc<'gc, Plugin>,
) -> Result<DomStr<'gc>, ApiError> {
    string(PDF_PLUGIN_FILENAME)
}

pub(crate) fn plugin_length<'gc>(_: &ApiCx<'_, 'gc>, _: Gc<'gc, Plugin>) -> Result<u32, ApiError> {
    const { assert!(PDF_MIME_TYPES.len() == 2) };
    Ok(2)
}

pub(crate) fn plugin_item<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, Plugin>,
    index: u32,
) -> Result<Option<Gc<'gc, MimeType>>, ApiError> {
    Ok(u8::try_from(index)
        .ok()
        .and_then(|i| cx.plugin_mime_type_item(this, i)))
}

pub(crate) fn plugin_named_item<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, Plugin>,
    name: &str,
) -> Result<Option<Gc<'gc, MimeType>>, ApiError> {
    let Some(pos) = PDF_MIME_TYPES.iter().position(|&entry| entry == name) else {
        return Ok(None);
    };
    Ok(u8::try_from(pos)
        .ok()
        .and_then(|i| cx.plugin_mime_type_item(this, i)))
}

pub(crate) fn mime_type_type<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, MimeType>,
) -> Result<DomStr<'gc>, ApiError> {
    let mime = PDF_MIME_TYPES
        .get(usize::from(cx.mime_type_index(this)))
        .copied()
        .unwrap_or("");
    string(mime)
}

pub(crate) fn mime_type_description<'gc>(
    _: &ApiCx<'_, 'gc>,
    _: Gc<'gc, MimeType>,
) -> Result<DomStr<'gc>, ApiError> {
    string(PDF_DESCRIPTION)
}

pub(crate) fn mime_type_suffixes<'gc>(
    _: &ApiCx<'_, 'gc>,
    _: Gc<'gc, MimeType>,
) -> Result<DomStr<'gc>, ApiError> {
    string(PDF_MIME_SUFFIXES)
}

pub(crate) fn mime_type_enabled_plugin<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, MimeType>,
) -> Result<Gc<'gc, Plugin>, ApiError> {
    Ok(cx.mime_type_enabled_plugin(this))
}
