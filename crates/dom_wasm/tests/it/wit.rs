//! `wit/machopo-dom.wit` is what the table generates.

use std::path::Path;

/// `MACHOPO_UPDATE_GOLDEN=1` writes it.
#[test]
fn the_wit_is_the_tables() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("wit/machopo-dom.wit");
    let wit = dom_wasm::wit::describe();
    if std::env::var_os("MACHOPO_UPDATE_GOLDEN").is_some() {
        std::fs::write(&path, wit).unwrap();
        return;
    }
    let written = std::fs::read_to_string(&path).unwrap();
    assert!(
        written == wit,
        "wit/machopo-dom.wit isn't the table's: run MACHOPO_UPDATE_GOLDEN=1 cargo test -p dom_wasm --test it wit"
    );
}

/// `for_each_member!`'s plain members are `wit::is_plain`'s (the WIT's
/// are the frozen ones of them: `the_wit_is_the_frozen_members`): none of the interfaces whose objects aren't
/// nodes (`EventTarget`, `Event`, `Window`, `Location`, the collections and
/// lists), nor an element interface's.
#[test]
fn a_guest_gets_the_plain_members() {
    let mut rows: Vec<(&str, &str, bool)> = Vec::new();
    macro_rules! row {
        ($interface:ident, $member:ident, $kind:ident, $path:ty, $class:ident) => {
            rows.push((
                stringify!($interface),
                stringify!($member),
                stringify!($class) == "plain",
            ));
        };
    }
    dom_api::for_each_member!(row);
    let mut skipped = Vec::new();
    // How many rows of a name came before: an overload's forms (and an
    // attribute's getter and setter) are rows of one name, in the
    // description's order, each plain or not by its own types.
    let mut seen = std::collections::HashMap::new();
    for (interface, member, plain) in rows {
        let member = member.trim_start_matches("r#");
        let desc = desc_of(interface);
        // An anonymous indexed getter's description has no name.
        let named = desc
            .members
            .iter()
            .any(|member_desc| member_desc.name == member);
        let nth = seen.entry((interface, member)).or_insert(0usize);
        let member_desc = desc
            .members
            .iter()
            .filter(|member_desc| member_desc.name == if named { member } else { "" })
            .nth(*nth)
            .unwrap_or_else(|| panic!("{interface}.{member} has a description"));
        *nth += 1;
        let wit = dom_wasm::wit::is_plain(desc, member_desc);
        assert_eq!(plain, wit, "{interface}.{member}");
        if !plain {
            skipped.push(format!("{interface}.{member}"));
        }
    }
    // Event handlers' IDL attributes are JS's alone for now: a guest has
    // no callbacks to set.
    skipped.retain(|member| {
        let name = member.split('.').nth(1).unwrap();
        dom::names::find(name)
            .and_then(dom::names::handler_attribute)
            .is_none()
    });
    // Whole interfaces whose objects aren't nodes, and element interfaces
    // (a guest's `this` is checked by its kind alone); of the other node
    // interfaces, the members giving an object that isn't a node (a
    // collection).
    let mut interfaces: Vec<&str> = skipped
        .iter()
        .map(|member| member.split('.').next().unwrap())
        .collect();
    interfaces.dedup();
    assert_eq!(
        interfaces,
        [
            "EventTarget",
            "Event",
            "CustomEvent",
            "PopStateEvent",
            "HashChangeEvent",
            "MessageEvent",
            "MessageChannel",
            "MessagePort",
            "Worker",
            "SharedWorker",
            "WorkerGlobalScope",
            "DedicatedWorkerGlobalScope",
            "SharedWorkerGlobalScope",
            "WorkerLocation",
            "WorkerNavigator",
            "CSS",
            "MediaQueryList",
            "MediaQueryListEvent",
            "TransitionEvent",
            "AnimationEvent",
            "AnimationTimeline",
            "AnimationEffect",
            "KeyframeEffect",
            "Animation",
            "CSSAnimation",
            "CSSTransition",
            "AnimationPlaybackEvent",
            "UIEvent",
            "MouseEvent",
            "WheelEvent",
            "PointerEvent",
            "FocusEvent",
            "KeyboardEvent",
            "InputEvent",
            "TextEvent",
            "CompositionEvent",
            "ErrorEvent",
            "PromiseRejectionEvent",
            "Window",
            "Screen",
            "ScreenOrientation",
            "BarProp",
            "VisualViewport",
            "Location",
            "Navigator",
            "NavigatorUAData",
            "PluginArray",
            "MimeTypeArray",
            "Plugin",
            "MimeType",
            "AbortController",
            "AbortSignal",
            "Headers",
            "Request",
            "Response",
            "IdleDeadline",
            "Scheduling",
            "Storage",
            "StorageEvent",
            "SecurityPolicyViolationEvent",
            "NetworkInformation",
            "Geolocation",
            "GeolocationPosition",
            "GeolocationCoordinates",
            "GeolocationPositionError",
            "WakeLock",
            "WakeLockSentinel",
            "Permissions",
            "Clipboard",
            "PermissionStatus",
            "StorageManager",
            "Notification",
            "Performance",
            "PerformanceEntry",
            "PerformanceMark",
            "PerformanceMeasure",
            "PerformanceObserver",
            "PerformanceObserverEntryList",
            "PerformanceResourceTiming",
            "PerformanceNavigationTiming",
            "PerformanceServerTiming",
            "PerformanceTimingConfidence",
            "PerformanceTiming",
            "PerformanceNavigation",
            "URL",
            "URLSearchParams",
            "CryptoKey",
            "SubtleCrypto",
            "Crypto",
            "UserActivation",
            "History",
            "Node",
            "Document",
            "DocumentType",
            "DocumentFragment",
            "ShadowRoot",
            "Element",
            "HTMLElement",
            "HTMLSlotElement",
            "HTMLTemplateElement",
            "HTMLMetaElement",
            "HTMLStyleElement",
            "HTMLHtmlElement",
            "HTMLTitleElement",
            "HTMLBodyElement",
            "HTMLHeadingElement",
            "HTMLParagraphElement",
            "HTMLHRElement",
            "HTMLPreElement",
            "HTMLQuoteElement",
            "HTMLOListElement",
            "HTMLUListElement",
            "HTMLMenuElement",
            "HTMLLIElement",
            "HTMLDListElement",
            "HTMLDivElement",
            "HTMLDataElement",
            "HTMLTimeElement",
            "HTMLBRElement",
            "HTMLModElement",
            "HTMLDirectoryElement",
            "HTMLFontElement",
            "HTMLParamElement",
            "HTMLMapElement",
            "HTMLTableElement",
            "HTMLTableCaptionElement",
            "HTMLTableColElement",
            "HTMLTableSectionElement",
            "HTMLTableRowElement",
            "HTMLTableCellElement",
            "HTMLAnchorElement",
            "HTMLAreaElement",
            "HTMLBaseElement",
            "HTMLLinkElement",
            "HTMLScriptElement",
            "HTMLIFrameElement",
            "PermissionsPolicy",
            "HTMLImageElement",
            "HTMLMediaElement",
            "HTMLAudioElement",
            "HTMLVideoElement",
            "VideoPlaybackQuality",
            "MediaError",
            "TimeRanges",
            "MediaSource",
            "SourceBuffer",
            "SourceBufferList",
            "HTMLTrackElement",
            "TextTrack",
            "TextTrackCueList",
            "TextTrackList",
            "TrackEvent",
            "HTMLSourceElement",
            "HTMLCanvasElement",
            "HTMLFormElement",
            "HTMLInputElement",
            "HTMLButtonElement",
            "HTMLSelectElement",
            "HTMLOptionElement",
            "HTMLOptGroupElement",
            "HTMLTextAreaElement",
            "HTMLLabelElement",
            "HTMLFieldSetElement",
            "HTMLLegendElement",
            "HTMLOutputElement",
            "ValidityState",
            "HTMLDataListElement",
            "HTMLProgressElement",
            "HTMLMeterElement",
            "HTMLDetailsElement",
            "HTMLDialogElement",
            "CustomElementRegistry",
            "StyleSheet",
            "CSSStyleSheet",
            "StyleSheetList",
            "MediaList",
            "CSSRuleList",
            "CSSRule",
            "CSSGroupingRule",
            "CSSStyleRule",
            "CSSNestedDeclarations",
            "CSSImportRule",
            "CSSConditionRule",
            "CSSMediaRule",
            "CSSContainerRule",
            "CSSScopeRule",
            "CSSLayerBlockRule",
            "CSSLayerStatementRule",
            "CSSKeyframesRule",
            "CSSKeyframeRule",
            "CSSFontFaceRule",
            "CSSPropertyRule",
            "DOMImplementation",
            "HTMLCollection",
            "HTMLAllCollection",
            "HTMLFormControlsCollection",
            "HTMLOptionsCollection",
            "NodeList",
            "RadioNodeList",
            "DOMTokenList",
            "DOMStringMap",
            "CSSStyleDeclaration",
            "CSSStyleProperties",
            "CSSFontFaceDescriptors",
            "MutationObserver",
            "MutationRecord",
            "IntersectionObserver",
            "IntersectionObserverEntry",
            "ResizeObserver",
            "ResizeObserverEntry",
            "ResizeObserverSize",
            "CanvasRenderingContext2D",
            "OffscreenCanvas",
            "OffscreenCanvasRenderingContext2D",
            "ImageBitmap",
            "ImageBitmapRenderingContext",
            "WebGLRenderingContext",
            "WebGL2RenderingContext",
            "WebGLContextEvent",
            "WebGLActiveInfo",
            "WebGLShaderPrecisionFormat",
            "ANGLE_instanced_arrays",
            "EXT_clip_control",
            "EXT_polygon_offset_clamp",
            "OES_draw_buffers_indexed",
            "OES_vertex_array_object",
            "WEBGL_compressed_texture_astc",
            "WEBGL_debug_shaders",
            "WEBGL_draw_buffers",
            "WEBGL_lose_context",
            "WEBGL_multi_draw",
            "WEBGL_polygon_mode",
            "WEBGL_provoking_vertex",
            "WEBGL_shader_pixel_local_storage",
            "CanvasGradient",
            "SVGElement",
            "SVGAnimatedString",
            "SVGMatrix",
            "SVGPoint",
            "SVGRect",
            "SVGGraphicsElement",
            "SVGGeometryElement",
            "SVGSVGElement",
            "SVGStyleElement",
            "SVGTextContentElement",
            "SVGScriptElement",
            "TextMetrics",
            "Path2D",
            "CanvasPattern",
            "Blob",
            "File",
            "FileReader",
            "ProgressEvent",
            "XMLHttpRequestEventTarget",
            "XMLHttpRequest",
            "ImageData",
            "DOMPointReadOnly",
            "DOMPoint",
            "DOMQuad",
            "DOMMatrixReadOnly",
            "DOMMatrix",
            "DOMRectReadOnly",
            "DOMRect",
            "DOMRectList",
            "CaretPosition",
            "CharacterData",
            "Text",
            "NamedNodeMap",
            "DOMParser",
            "XPathEvaluator",
            "XPathExpression",
            "XPathResult",
            "XMLSerializer",
            "AbstractRange",
            "StaticRange",
            "Range",
            "Selection",
            "NodeIterator",
            "TreeWalker",
            "Comment",
            "ProcessingInstruction",
            "TextDecoder",
            "TextEncoder",
            "FormDataEvent",
            "FormData",
            "SubmitEvent",
            "ToggleEvent",
            "DOMStringList",
            "IDBVersionChangeEvent",
            "IDBKeyRange",
            "IDBRequest",
            "IDBOpenDBRequest",
            "IDBFactory",
            "IDBDatabase",
            "IDBTransaction",
            "IDBObjectStore",
            "IDBIndex",
            "IDBCursor",
            "IDBCursorWithValue",
            "FontFace",
            "FontFaceSet",
            "FontFaceSetLoadEvent",
            "CloseEvent",
            "WebSocket",
            "EventSource",
            "BroadcastChannel",
            "DataTransfer",
            "ClipboardEvent",
            "ReportBody",
            "TestReportBody",
            "CSPViolationReportBody",
            "COEPReportBody",
            "Report",
            "ReportingObserver",
        ]
    );
    for interface in interfaces {
        let desc = desc_of(interface);
        if desc.node && desc.element.is_none() {
            let members: Vec<_> = skipped
                .iter()
                .filter(|member| member.split('.').next() == Some(interface))
                .collect();
            let expected: &[&str] = match interface {
                // A live list; a dictionary.
                "Node" => &["childNodes", "getRootNode"],
                // The constructor (the caller's realm's document), a static
                // operation (no `this`), an observable array and its
                // setting operation (whose sheet isn't a node), the
                // sheet list, collections, a sequence of nodes, the variadic
                // `(Node or DOMString)...` (`ParentNode`'s and
                // `ChildNode`'s), a range, the selection and the traversals
                // (no node's, and the filters are callbacks), and the
                // variadic `DOMString...` (`write`'s and `writeln`'s).
                "Document" => &[
                    "write",
                    "writeln",
                    // Its form of three arguments, `window.open()`'s
                    // (a window).
                    "open",
                    "constructor",
                    "parseHTMLUnsafe",
                    "styleSheets",
                    "adoptedStyleSheets",
                    "setAdoptedStyleSheet",
                    "defaultView",
                    // Its getter and its setter (the attribute's whole).
                    "location",
                    "location",
                    "createRange",
                    "getSelection",
                    "timeline",
                    "getAnimations",
                    "fonts",
                    "permissionsPolicy",
                    "createNodeIterator",
                    "createTreeWalker",
                    // XPath: its resolver is a callback, its objects no
                    // nodes.
                    "createExpression",
                    "evaluate",
                    "implementation",
                    "forms",
                    "createEvent",
                    "getElementsByTagNameNS",
                    "getElementsByTagName",
                    "getElementsByClassName",
                    "children",
                    "prepend",
                    "append",
                    "replaceChildren",
                    "querySelectorAll",
                    "elementsFromPoint",
                    "caretPositionFromPoint",
                    "caretRangeFromPoint",
                    "getElementsByName",
                    "links",
                    "anchors",
                    "images",
                    "embeds",
                    "plugins",
                    "scripts",
                    "all",
                    // The document's own event handlers, no content
                    // attribute's (getter and setter each).
                    "onvisibilitychange",
                    "onvisibilitychange",
                    "onprerenderingchange",
                    "onprerenderingchange",
                    // Fullscreen API (Promise and event handlers).
                    "exitFullscreen",
                    "onfullscreenchange",
                    "onfullscreenchange",
                    "onfullscreenerror",
                    "onfullscreenerror",
                    // Storage Access API (Promise-returning, JS-only).
                    "hasStorageAccess",
                    "requestStorageAccess",
                ],
                "DocumentType" | "CharacterData" => &["before", "after", "replaceWith"],
                // The constructors (the caller's realm's document).
                "Text" | "Comment" => &["constructor"],
                // CSSOM `LinkStyle`: returns a `CSSStyleSheet`, not a node.
                "ProcessingInstruction" => &["sheet"],
                // Whole: its kind, a fragment's, doesn't tell a shadow root.
                "ShadowRoot" => &[
                    "styleSheets",
                    "adoptedStyleSheets",
                    "setAdoptedStyleSheet",
                    "deleteAdoptedStyleSheet",
                    "mode",
                    "delegatesFocus",
                    "slotAssignment",
                    "clonable",
                    "serializable",
                    "host",
                    "activeElement",
                    "fullscreenElement",
                    "elementFromPoint",
                    "elementsFromPoint",
                    "getAnimations",
                    "innerHTML",
                    "innerHTML",
                    "setHTMLUnsafe",
                    "getHTML",
                ],
                // The constructor (the caller's realm's document).
                "DocumentFragment" => &[
                    "constructor",
                    "children",
                    "prepend",
                    "append",
                    "replaceChildren",
                    "querySelectorAll",
                ],
                // `classList`'s getter and setter, a sequence of strings and
                // the attributes' map.
                "Element" => &[
                    "attachShadow",
                    "shadowRoot",
                    "before",
                    "after",
                    "replaceWith",
                    "classList",
                    "classList",
                    "getAttributeNames",
                    "attributes",
                    "getHTML",
                    "getElementsByTagNameNS",
                    "getElementsByTagName",
                    "getElementsByClassName",
                    "children",
                    "prepend",
                    "append",
                    "replaceChildren",
                    "querySelectorAll",
                    "getClientRects",
                    "getBoundingClientRect",
                    // A dictionary.
                    "checkVisibility",
                    // Promises, a dictionary or a boolean (`scrollIntoView`).
                    "scroll",
                    "scroll",
                    "scrollTo",
                    "scrollTo",
                    "scrollBy",
                    "scrollBy",
                    "scrollIntoView",
                    // Animations, keyframes (script objects).
                    "animate",
                    "getAnimations",
                    // Fullscreen API (Promise, dictionary, and event handlers).
                    "requestFullscreen",
                    "onfullscreenchange",
                    "onfullscreenchange",
                    "onfullscreenerror",
                    "onfullscreenerror",
                ],
                // SVG's values (`SVGRect`, `SVGMatrix`, `SVGPoint`), and
                // a `DOMPointInit`.
                "SVGGraphicsElement" => &["getBBox", "getCTM", "getScreenCTM"],
                "SVGGeometryElement" => &["isPointInFill", "isPointInStroke", "getPointAtLength"],
                "SVGTextContentElement" => &[
                    "getStartPositionOfChar",
                    "getEndPositionOfChar",
                    "getExtentOfChar",
                    "getCharNumAtPosition",
                ],
                other => panic!("{other} has members giving objects"),
            };
            // In any order: the table's is the prototype's.
            let mut members: Vec<&String> = members;
            members.sort();
            let mut expected: Vec<String> = expected
                .iter()
                .map(|member| format!("{interface}.{member}"))
                .collect();
            expected.sort();
            assert_eq!(members, expected.iter().collect::<Vec<_>>(), "{interface}");
        }
    }
}

fn desc_of(name: &str) -> &'static dom_api::InterfaceDesc {
    dom_api::INTERFACES
        .iter()
        .find(|desc| desc.name == name)
        .unwrap()
}

/// The WIT's members are the frozen ones (`wit::FROZEN`), each plain
/// still, and the added ones (`wit::ADDED`), each one a guest can hold: a
/// member the table changes out of that, or a name with no member, shows
/// here, not as a guest's missing import.
#[test]
fn the_wit_is_the_listed_members() {
    let mut in_wit = Vec::new();
    for interface in dom_api::INTERFACES {
        for member in interface.members {
            if !matches!(member.kind, dom_api::MemberKind::Constant(_))
                && dom_wasm::wit::in_wit(interface, member)
            {
                in_wit.push(dom_wasm::wit::function_name(
                    interface.name,
                    member.name,
                    member.kind,
                ));
            }
        }
    }
    in_wit.sort();
    let mut listed: Vec<String> = dom_wasm::wit::FROZEN
        .iter()
        .chain(dom_wasm::wit::ADDED)
        .map(|name| (*name).to_owned())
        .collect();
    listed.sort();
    assert_eq!(in_wit, listed);
}
