//! The table: interfaces, their parents and kinds, members and types, and
//! one typed path for each member that has one.

use dom::NodeKind;
use dom_api::{INTERFACES, Interface, MemberKind, TypeDesc, TypedMember, TypedVisitor};

fn interface(name: &str) -> &'static dom_api::InterfaceDesc {
    INTERFACES
        .iter()
        .find(|desc| desc.name == name)
        .unwrap_or_else(|| panic!("no interface {name}"))
}

#[test]
fn interfaces_have_their_parents_and_kinds_parents_first() {
    let names: Vec<_> = INTERFACES.iter().map(|desc| desc.name).collect();
    assert_eq!(
        names,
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
            "DocumentTimeline",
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
            "NotRestoredReasons",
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
            "HTMLHeadElement",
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
            "HTMLSpanElement",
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
            "HTMLUnknownElement",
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
            "HTMLPictureElement",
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
            "CSSSupportsRule",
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
            "WebGLObject",
            "WebGLBuffer",
            "WebGLFramebuffer",
            "WebGLProgram",
            "WebGLQuery",
            "WebGLRenderbuffer",
            "WebGLSampler",
            "WebGLShader",
            "WebGLSync",
            "WebGLTexture",
            "WebGLTransformFeedback",
            "WebGLVertexArrayObject",
            "WebGLActiveInfo",
            "WebGLShaderPrecisionFormat",
            "WebGLUniformLocation",
            "ANGLE_instanced_arrays",
            "EXT_blend_minmax",
            "EXT_clip_control",
            "EXT_color_buffer_float",
            "EXT_color_buffer_half_float",
            "EXT_conservative_depth",
            "EXT_depth_clamp",
            "EXT_float_blend",
            "EXT_frag_depth",
            "EXT_polygon_offset_clamp",
            "EXT_render_snorm",
            "EXT_shader_texture_lod",
            "EXT_texture_compression_bptc",
            "EXT_texture_compression_rgtc",
            "EXT_texture_filter_anisotropic",
            "EXT_texture_mirror_clamp_to_edge",
            "EXT_texture_norm16",
            "EXT_sRGB",
            "KHR_parallel_shader_compile",
            "NV_shader_noperspective_interpolation",
            "OES_draw_buffers_indexed",
            "OES_element_index_uint",
            "OES_fbo_render_mipmap",
            "OES_sample_variables",
            "OES_shader_multisample_interpolation",
            "OES_standard_derivatives",
            "OES_texture_float",
            "OES_texture_float_linear",
            "OES_texture_half_float",
            "OES_texture_half_float_linear",
            "OES_vertex_array_object",
            "WebGLVertexArrayObjectOES",
            "WEBGL_blend_func_extended",
            "WEBGL_clip_cull_distance",
            "WEBGL_color_buffer_float",
            "WEBGL_compressed_texture_astc",
            "WEBGL_compressed_texture_etc",
            "WEBGL_compressed_texture_etc1",
            "WEBGL_compressed_texture_pvrtc",
            "WEBGL_compressed_texture_s3tc",
            "WEBGL_compressed_texture_s3tc_srgb",
            "WEBGL_debug_renderer_info",
            "WEBGL_debug_shaders",
            "WEBGL_depth_texture",
            "WEBGL_draw_buffers",
            "WEBGL_lose_context",
            "WEBGL_multi_draw",
            "WEBGL_polygon_mode",
            "WEBGL_provoking_vertex",
            "WEBGL_render_shared_exponent",
            "WEBGL_shader_pixel_local_storage",
            "WEBGL_stencil_texturing",
            "CanvasGradient",
            "SVGElement",
            "SVGAnimatedString",
            "SVGMatrix",
            "SVGPoint",
            "SVGRect",
            "SVGGraphicsElement",
            "SVGGeometryElement",
            "SVGSVGElement",
            "SVGGElement",
            "SVGDefsElement",
            "SVGDescElement",
            "SVGMetadataElement",
            "SVGTitleElement",
            "SVGSymbolElement",
            "SVGUseElement",
            "SVGSwitchElement",
            "SVGStyleElement",
            "SVGPathElement",
            "SVGRectElement",
            "SVGCircleElement",
            "SVGEllipseElement",
            "SVGLineElement",
            "SVGPolylineElement",
            "SVGPolygonElement",
            "SVGTextContentElement",
            "SVGTextPositioningElement",
            "SVGTextElement",
            "SVGTSpanElement",
            "SVGTextPathElement",
            "SVGImageElement",
            "SVGForeignObjectElement",
            "SVGMarkerElement",
            "SVGGradientElement",
            "SVGLinearGradientElement",
            "SVGRadialGradientElement",
            "SVGStopElement",
            "SVGPatternElement",
            "SVGScriptElement",
            "SVGAElement",
            "SVGViewElement",
            "SVGClipPathElement",
            "SVGMaskElement",
            "SVGFilterElement",
            "SVGFEBlendElement",
            "SVGFEColorMatrixElement",
            "SVGFEComponentTransferElement",
            "SVGComponentTransferFunctionElement",
            "SVGFEFuncRElement",
            "SVGFEFuncGElement",
            "SVGFEFuncBElement",
            "SVGFEFuncAElement",
            "SVGFECompositeElement",
            "SVGFEConvolveMatrixElement",
            "SVGFEDiffuseLightingElement",
            "SVGFEDistantLightElement",
            "SVGFEPointLightElement",
            "SVGFESpotLightElement",
            "SVGFEDisplacementMapElement",
            "SVGFEDropShadowElement",
            "SVGFEFloodElement",
            "SVGFEGaussianBlurElement",
            "SVGFEImageElement",
            "SVGFEMergeElement",
            "SVGFEMergeNodeElement",
            "SVGFEMorphologyElement",
            "SVGFEOffsetElement",
            "SVGFESpecularLightingElement",
            "SVGFETileElement",
            "SVGFETurbulenceElement",
            "SVGAnimationElement",
            "SVGAnimateElement",
            "SVGSetElement",
            "SVGAnimateMotionElement",
            "SVGMPathElement",
            "SVGAnimateTransformElement",
            "TextMetrics",
            "Path2D",
            "CanvasPattern",
            "Blob",
            "File",
            "FileReader",
            "ProgressEvent",
            "XMLHttpRequestEventTarget",
            "XMLHttpRequestUpload",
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
            "Attr",
            "NamedNodeMap",
            "DOMParser",
            "XPathEvaluator",
            "XPathExpression",
            "XPathResult",
            "XMLSerializer",
            "CDATASection",
            "AbstractRange",
            "StaticRange",
            "Range",
            "Selection",
            "NodeIterator",
            "TreeWalker",
            "XMLDocument",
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
    for (index, desc) in INTERFACES.iter().enumerate() {
        if let Some(parent) = desc.parent {
            let parent = names.iter().position(|name| *name == parent).unwrap();
            assert!(parent < index, "{} after its parent", desc.name);
        }
    }
    assert_eq!(interface("EventTarget").parent, None);
    assert_eq!(interface("Node").parent, Some("EventTarget"));
    assert_eq!(interface("Text").parent, Some("CharacterData"));
    assert_eq!(interface("Element").kinds, [NodeKind::Element]);
    assert!(interface("CharacterData").kinds.is_empty());
    // Node interfaces' objects are nodes; the others' aren't, and have no
    // kinds.
    for desc in INTERFACES {
        let node = !matches!(
            desc.name,
            "EventTarget"
                | "Event"
                | "CustomEvent"
                | "MessageEvent"
                | "MessageChannel"
                | "MessagePort"
                | "UIEvent"
                | "MouseEvent"
                | "WheelEvent"
                | "PointerEvent"
                | "FocusEvent"
                | "KeyboardEvent"
                | "InputEvent"
                | "TextEvent"
                | "ErrorEvent"
                | "PromiseRejectionEvent"
                | "Window"
                | "Screen"
                | "ScreenOrientation"
                | "BarProp"
                | "VisualViewport"
                | "Location"
                | "History"
                | "PopStateEvent"
                | "HashChangeEvent"
                | "HTMLCollection"
                | "HTMLAllCollection"
                | "HTMLFormControlsCollection"
                | "HTMLOptionsCollection"
                | "NodeList"
                | "RadioNodeList"
                | "DOMTokenList"
                | "DOMStringMap"
                | "CSSStyleDeclaration"
                | "CSSStyleProperties"
                | "CSSFontFaceDescriptors"
                | "MutationObserver"
                | "MutationRecord"
                | "IntersectionObserver"
                | "IntersectionObserverEntry"
                | "ResizeObserver"
                | "ResizeObserverEntry"
                | "ResizeObserverSize"
                | "CanvasRenderingContext2D"
                | "OffscreenCanvas"
                | "OffscreenCanvasRenderingContext2D"
                | "ImageBitmap"
                | "ImageBitmapRenderingContext"
                | "WebGLRenderingContext"
                | "WebGL2RenderingContext"
                | "WebGLObject"
                | "WebGLBuffer"
                | "WebGLFramebuffer"
                | "WebGLProgram"
                | "WebGLQuery"
                | "WebGLRenderbuffer"
                | "WebGLSampler"
                | "WebGLShader"
                | "WebGLSync"
                | "WebGLTexture"
                | "WebGLTransformFeedback"
                | "WebGLVertexArrayObject"
                | "WebGLActiveInfo"
                | "WebGLShaderPrecisionFormat"
                | "WebGLUniformLocation"
                | "ANGLE_instanced_arrays"
                | "EXT_blend_minmax"
                | "EXT_clip_control"
                | "EXT_color_buffer_float"
                | "EXT_color_buffer_half_float"
                | "EXT_conservative_depth"
                | "EXT_depth_clamp"
                | "EXT_float_blend"
                | "EXT_frag_depth"
                | "EXT_polygon_offset_clamp"
                | "EXT_render_snorm"
                | "EXT_shader_texture_lod"
                | "EXT_texture_compression_bptc"
                | "EXT_texture_compression_rgtc"
                | "EXT_texture_filter_anisotropic"
                | "EXT_texture_mirror_clamp_to_edge"
                | "EXT_texture_norm16"
                | "EXT_sRGB"
                | "KHR_parallel_shader_compile"
                | "NV_shader_noperspective_interpolation"
                | "OES_draw_buffers_indexed"
                | "OES_element_index_uint"
                | "OES_fbo_render_mipmap"
                | "OES_sample_variables"
                | "OES_shader_multisample_interpolation"
                | "OES_standard_derivatives"
                | "OES_texture_float"
                | "OES_texture_float_linear"
                | "OES_texture_half_float"
                | "OES_texture_half_float_linear"
                | "OES_vertex_array_object"
                | "WebGLVertexArrayObjectOES"
                | "WEBGL_blend_func_extended"
                | "WEBGL_clip_cull_distance"
                | "WEBGL_color_buffer_float"
                | "WEBGL_compressed_texture_astc"
                | "WEBGL_compressed_texture_etc"
                | "WEBGL_compressed_texture_etc1"
                | "WEBGL_compressed_texture_pvrtc"
                | "WEBGL_compressed_texture_s3tc"
                | "WEBGL_compressed_texture_s3tc_srgb"
                | "WEBGL_debug_renderer_info"
                | "WEBGL_debug_shaders"
                | "WEBGL_depth_texture"
                | "WEBGL_draw_buffers"
                | "WEBGL_lose_context"
                | "WEBGL_multi_draw"
                | "WEBGL_polygon_mode"
                | "WEBGL_provoking_vertex"
                | "WEBGL_render_shared_exponent"
                | "WEBGL_shader_pixel_local_storage"
                | "WEBGL_stencil_texturing"
                | "CanvasGradient"
                | "CanvasPattern"
                | "SVGAnimatedString"
                | "SVGMatrix"
                | "SVGPoint"
                | "SVGRect"
                | "TextMetrics"
                | "Path2D"
                | "Blob"
                | "ImageData"
                | "DOMPointReadOnly"
                | "DOMPoint"
                | "DOMQuad"
                | "DOMMatrixReadOnly"
                | "DOMMatrix"
                | "DOMRectReadOnly"
                | "DOMRect"
                | "DOMRectList"
                | "CaretPosition"
                | "DOMImplementation"
                | "CustomElementRegistry"
                | "Navigator"
                | "NavigatorUAData"
                | "PluginArray"
                | "MimeTypeArray"
                | "Plugin"
                | "MimeType"
                | "UserActivation"
                | "AbortController"
                | "AbortSignal"
                | "Headers"
                | "Request"
                | "Response"
                | "IdleDeadline"
                | "Scheduling"
                | "Storage"
                | "StorageEvent"
                | "WebGLContextEvent"
                | "SecurityPolicyViolationEvent"
                | "NetworkInformation"
                | "Geolocation"
                | "GeolocationPosition"
                | "GeolocationCoordinates"
                | "GeolocationPositionError"
                | "WakeLock"
                | "WakeLockSentinel"
                | "Permissions"
                | "Clipboard"
                | "PermissionStatus"
                | "StorageManager"
                | "Notification"
                | "Performance"
                | "PerformanceEntry"
                | "PerformanceMark"
                | "PerformanceMeasure"
                | "PerformanceObserver"
                | "PerformanceObserverEntryList"
                | "ReportBody"
                | "TestReportBody"
                | "CSPViolationReportBody"
                | "COEPReportBody"
                | "Report"
                | "ReportingObserver"
                | "PerformanceResourceTiming"
                | "PerformanceNavigationTiming"
                | "PerformanceServerTiming"
                | "NotRestoredReasons"
                | "PerformanceTimingConfidence"
                | "PerformanceTiming"
                | "PerformanceNavigation"
                | "URL"
                | "URLSearchParams"
                | "CryptoKey"
                | "SubtleCrypto"
                | "Crypto"
                | "File"
                | "FileReader"
                | "ProgressEvent"
                | "XMLHttpRequestEventTarget"
                | "XMLHttpRequestUpload"
                | "XMLHttpRequest"
                | "CSS"
                | "MediaQueryList"
                | "MediaQueryListEvent"
                | "TransitionEvent"
                | "AnimationEvent"
                | "AnimationTimeline"
                | "DocumentTimeline"
                | "AnimationEffect"
                | "KeyframeEffect"
                | "Animation"
                | "CSSAnimation"
                | "CSSTransition"
                | "AnimationPlaybackEvent"
                | "StyleSheet"
                | "CSSStyleSheet"
                | "StyleSheetList"
                | "MediaList"
                | "CSSRuleList"
                | "CSSRule"
                | "CSSGroupingRule"
                | "CSSStyleRule"
                | "CSSNestedDeclarations"
                | "CSSImportRule"
                | "CSSConditionRule"
                | "CSSMediaRule"
                | "CSSSupportsRule"
                | "CSSContainerRule"
                | "CSSScopeRule"
                | "CSSLayerBlockRule"
                | "CSSLayerStatementRule"
                | "CSSKeyframesRule"
                | "CSSKeyframeRule"
                | "CSSFontFaceRule"
                | "CSSPropertyRule"
                | "NamedNodeMap"
                | "DOMParser"
                | "XPathEvaluator"
                | "XPathExpression"
                | "XPathResult"
                | "XMLSerializer"
                | "TextDecoder"
                | "TextEncoder"
                | "FormDataEvent"
                | "FormData"
                | "SubmitEvent"
                | "ToggleEvent"
                | "AbstractRange"
                | "StaticRange"
                | "Range"
                | "NodeIterator"
                | "TreeWalker"
                | "Selection"
                | "Worker"
                | "SharedWorker"
                | "WorkerGlobalScope"
                | "DedicatedWorkerGlobalScope"
                | "SharedWorkerGlobalScope"
                | "WorkerLocation"
                | "WorkerNavigator"
                | "DOMStringList"
                | "IDBVersionChangeEvent"
                | "IDBKeyRange"
                | "IDBRequest"
                | "IDBOpenDBRequest"
                | "IDBFactory"
                | "IDBDatabase"
                | "IDBTransaction"
                | "IDBObjectStore"
                | "IDBIndex"
                | "IDBCursor"
                | "IDBCursorWithValue"
                | "FontFace"
                | "FontFaceSet"
                | "FontFaceSetLoadEvent"
                | "CloseEvent"
                | "WebSocket"
                | "EventSource"
                | "BroadcastChannel"
                | "DataTransfer"
                | "ClipboardEvent"
                | "CompositionEvent"
                | "ValidityState"
                | "PermissionsPolicy"
                | "MediaError"
                | "TimeRanges"
                | "VideoPlaybackQuality"
                | "MediaSource"
                | "SourceBuffer"
                | "SourceBufferList"
                | "TextTrack"
                | "TextTrackCueList"
                | "TextTrackList"
                | "TrackEvent"
        );
        assert_eq!(desc.node, node, "{}", desc.name);
        assert!(node || desc.kinds.is_empty(), "{}", desc.name);
    }
}

/// Each interface in the globals WebIDL's `[Exposed]` names: every one in a
/// window's but a worker's globals', locations' and navigators' own; a
/// worker's, those the specs' IDL exposes in `Worker` too (`*` included),
/// none of a document's; `DedicatedWorkerGlobalScope` in a dedicated
/// worker's alone.
#[test]
fn interfaces_are_exposed_in_their_globals() {
    let mut in_workers: Vec<_> = INTERFACES
        .iter()
        .filter(|desc| desc.exposed.in_dedicated_worker())
        .map(|desc| desc.name)
        .collect();
    in_workers.sort_unstable();
    assert_eq!(
        in_workers,
        [
            "ANGLE_instanced_arrays",
            "AbortController",
            "AbortSignal",
            "Blob",
            "BroadcastChannel",
            "COEPReportBody",
            "CSPViolationReportBody",
            "CanvasGradient",
            "CanvasPattern",
            "CloseEvent",
            "Crypto",
            "CryptoKey",
            "CustomEvent",
            "DOMMatrix",
            "DOMMatrixReadOnly",
            "DOMPoint",
            "DOMPointReadOnly",
            "DOMQuad",
            "DOMRect",
            "DOMRectReadOnly",
            "DOMStringList",
            "DedicatedWorkerGlobalScope",
            "EXT_blend_minmax",
            "EXT_clip_control",
            "EXT_color_buffer_float",
            "EXT_color_buffer_half_float",
            "EXT_conservative_depth",
            "EXT_depth_clamp",
            "EXT_float_blend",
            "EXT_frag_depth",
            "EXT_polygon_offset_clamp",
            "EXT_render_snorm",
            "EXT_sRGB",
            "EXT_shader_texture_lod",
            "EXT_texture_compression_bptc",
            "EXT_texture_compression_rgtc",
            "EXT_texture_filter_anisotropic",
            "EXT_texture_mirror_clamp_to_edge",
            "EXT_texture_norm16",
            "ErrorEvent",
            "Event",
            "EventSource",
            "EventTarget",
            "File",
            "FileReader",
            "FormData",
            "Headers",
            "IDBCursor",
            "IDBCursorWithValue",
            "IDBDatabase",
            "IDBFactory",
            "IDBIndex",
            "IDBKeyRange",
            "IDBObjectStore",
            "IDBOpenDBRequest",
            "IDBRequest",
            "IDBTransaction",
            "IDBVersionChangeEvent",
            "ImageBitmap",
            "ImageBitmapRenderingContext",
            "ImageData",
            "KHR_parallel_shader_compile",
            "MessageChannel",
            "MessageEvent",
            "MessagePort",
            "NV_shader_noperspective_interpolation",
            "NavigatorUAData",
            "NetworkInformation",
            "Notification",
            "OES_draw_buffers_indexed",
            "OES_element_index_uint",
            "OES_fbo_render_mipmap",
            "OES_sample_variables",
            "OES_shader_multisample_interpolation",
            "OES_standard_derivatives",
            "OES_texture_float",
            "OES_texture_float_linear",
            "OES_texture_half_float",
            "OES_texture_half_float_linear",
            "OES_vertex_array_object",
            "OffscreenCanvas",
            "OffscreenCanvasRenderingContext2D",
            "Path2D",
            "Performance",
            "PerformanceEntry",
            "PerformanceMark",
            "PerformanceMeasure",
            "PerformanceObserver",
            "PerformanceObserverEntryList",
            "PerformanceResourceTiming",
            "PerformanceServerTiming",
            "PermissionStatus",
            "Permissions",
            "ProgressEvent",
            "PromiseRejectionEvent",
            "Report",
            "ReportBody",
            "ReportingObserver",
            "Request",
            "Response",
            "SecurityPolicyViolationEvent",
            "StorageManager",
            "SubtleCrypto",
            "TestReportBody",
            "TextDecoder",
            "TextEncoder",
            "TextMetrics",
            "URL",
            "URLSearchParams",
            "WEBGL_blend_func_extended",
            "WEBGL_clip_cull_distance",
            "WEBGL_color_buffer_float",
            "WEBGL_compressed_texture_astc",
            "WEBGL_compressed_texture_etc",
            "WEBGL_compressed_texture_etc1",
            "WEBGL_compressed_texture_pvrtc",
            "WEBGL_compressed_texture_s3tc",
            "WEBGL_compressed_texture_s3tc_srgb",
            "WEBGL_debug_renderer_info",
            "WEBGL_debug_shaders",
            "WEBGL_depth_texture",
            "WEBGL_draw_buffers",
            "WEBGL_lose_context",
            "WEBGL_multi_draw",
            "WEBGL_polygon_mode",
            "WEBGL_provoking_vertex",
            "WEBGL_render_shared_exponent",
            "WEBGL_shader_pixel_local_storage",
            "WEBGL_stencil_texturing",
            "WebGL2RenderingContext",
            "WebGLActiveInfo",
            "WebGLBuffer",
            "WebGLContextEvent",
            "WebGLFramebuffer",
            "WebGLObject",
            "WebGLProgram",
            "WebGLQuery",
            "WebGLRenderbuffer",
            "WebGLRenderingContext",
            "WebGLSampler",
            "WebGLShader",
            "WebGLShaderPrecisionFormat",
            "WebGLSync",
            "WebGLTexture",
            "WebGLTransformFeedback",
            "WebGLUniformLocation",
            "WebGLVertexArrayObject",
            "WebGLVertexArrayObjectOES",
            "WebSocket",
            "Worker",
            "WorkerGlobalScope",
            "WorkerLocation",
            "WorkerNavigator",
            "XMLHttpRequest",
            "XMLHttpRequestEventTarget",
            "XMLHttpRequestUpload",
        ]
    );
    // Every one in a window's but a worker's globals' own, its location's
    // and its navigator's.
    let not_in_windows: Vec<_> = INTERFACES
        .iter()
        .filter(|desc| !desc.exposed.window)
        .map(|desc| desc.name)
        .collect();
    assert_eq!(
        not_in_windows,
        [
            "WorkerGlobalScope",
            "DedicatedWorkerGlobalScope",
            "SharedWorkerGlobalScope",
            "WorkerLocation",
            "WorkerNavigator"
        ]
    );
    let dedicated_only: Vec<_> = INTERFACES
        .iter()
        .filter(|desc| desc.exposed.dedicated_worker)
        .map(|desc| desc.name)
        .collect();
    assert_eq!(dedicated_only, ["DedicatedWorkerGlobalScope"]);
    let shared_only: Vec<_> = INTERFACES
        .iter()
        .filter(|desc| desc.exposed.shared_worker)
        .map(|desc| desc.name)
        .collect();
    assert_eq!(shared_only, ["SharedWorkerGlobalScope"]);
    let mut in_shared: Vec<_> = INTERFACES
        .iter()
        .filter(|desc| desc.exposed.in_shared_worker())
        .map(|desc| desc.name)
        .collect();
    in_shared.sort_unstable();
    let mut expected_shared = in_workers;
    expected_shared.retain(|&name| name != "DedicatedWorkerGlobalScope");
    expected_shared.push("SharedWorkerGlobalScope");
    expected_shared.sort_unstable();
    assert_eq!(in_shared, expected_shared);
    assert!(interface("SharedWorker").exposed.window);
    assert!(!interface("SharedWorker").exposed.in_dedicated_worker());
    assert!(!interface("SharedWorker").exposed.in_shared_worker());
    let node = interface("Node").exposed;
    assert!(node.window && !node.in_dedicated_worker() && !node.in_shared_worker());
}

/// Each member in its interface's globals but those whose IDL exposes it
/// in fewer (`[Exposed=Window]` on a member: Navigation Timing's, of a
/// document), and in none its interface isn't.
#[test]
fn members_are_exposed_in_their_interface_s_globals_or_fewer() {
    let mut fewer = Vec::new();
    for desc in INTERFACES {
        for member in desc.members {
            let (of, its) = (desc.exposed, member.exposed);
            assert!(
                (of.window || !its.window)
                    && (of.worker || !its.worker)
                    && (of.in_dedicated_worker() || !its.in_dedicated_worker())
                    && (of.in_shared_worker() || !its.in_shared_worker()),
                "{}.{}",
                desc.name,
                member.name
            );
            if its != of {
                fewer.push(format!("{}.{}", desc.name, member.name));
            }
        }
    }
    assert_eq!(
        fewer,
        [
            "StorageManager.persist",
            "Notification.requestPermission",
            "Performance.timing",
            "Performance.navigation",
            "XMLHttpRequest.responseXML",
            "DOMMatrixReadOnly.toString",
            "DOMMatrix.setMatrixValue",
        ]
    );
    assert_eq!(
        interface("Performance").members[0].exposed,
        interface("Performance").exposed
    );
}

/// An interface accepts its own kinds and its descendants'.
#[test]
fn interfaces_accept_their_kinds_and_their_descendants() {
    use dom_api::interfaces::{
        CharacterData, Comment, Document, DocumentFragment, DocumentType, Element, Node,
        ProcessingInstruction, Text,
    };
    let every = [
        NodeKind::Document,
        NodeKind::DocumentType,
        NodeKind::DocumentFragment,
        NodeKind::Element,
        NodeKind::Text,
        NodeKind::Comment,
        NodeKind::ProcessingInstruction,
        NodeKind::Attr,
    ];
    for kind in every {
        assert!(Node::accepts(kind), "{kind:?}");
        // A node is an event target.
        assert!(dom_api::interfaces::EventTarget::accepts(kind), "{kind:?}");
        assert!(!dom_api::interfaces::Event::accepts(kind), "{kind:?}");
        // Each kind's most derived interface is one of the table's.
        assert!(
            INTERFACES.iter().any(|desc| desc.kinds.contains(&kind)),
            "{kind:?}"
        );
    }
    for kind in [
        NodeKind::Text,
        NodeKind::Comment,
        NodeKind::ProcessingInstruction,
    ] {
        assert!(CharacterData::accepts(kind), "{kind:?}");
    }
    assert!(Comment::accepts(NodeKind::Comment) && !Comment::accepts(NodeKind::Text));
    assert!(ProcessingInstruction::accepts(
        NodeKind::ProcessingInstruction
    ));
    assert!(
        DocumentType::accepts(NodeKind::DocumentType) && !DocumentType::accepts(NodeKind::Document)
    );
    assert!(DocumentFragment::accepts(NodeKind::DocumentFragment));
    assert!(!Element::accepts(NodeKind::DocumentFragment));
    assert!(CharacterData::accepts(NodeKind::Text));
    assert!(Text::accepts(NodeKind::Text));
    assert!(!CharacterData::accepts(NodeKind::Element));
    assert!(Element::accepts(NodeKind::Element));
    assert!(!Element::accepts(NodeKind::Text));
    assert!(!Element::accepts(NodeKind::Document));
    assert!(Document::accepts(NodeKind::Document));
    assert!(!Document::accepts(NodeKind::Element));
    assert!(dom_api::interfaces::Attr::accepts(NodeKind::Attr));
    assert!(!Element::accepts(NodeKind::Attr) && !CharacterData::accepts(NodeKind::Attr));
}

#[test]
fn members_are_described_with_their_kinds_and_types() {
    let node = interface("Node");
    let member = |name: &str, kind: MemberKind| {
        node.members
            .iter()
            .find(|m| {
                m.name == name && std::mem::discriminant(&m.kind) == std::mem::discriminant(&kind)
            })
            .unwrap_or_else(|| panic!("no {name}"))
    };
    assert_eq!(
        member("TEXT_NODE", MemberKind::Constant(0)).kind,
        MemberKind::Constant(3)
    );
    assert_eq!(
        member("DOCUMENT_NODE", MemberKind::Constant(0)).kind,
        MemberKind::Constant(9)
    );
    let insert = member("insertBefore", MemberKind::Method);
    assert_eq!(insert.required(), 2);
    assert_eq!(insert.params[0].name, "node");
    assert_eq!(insert.params[0].ty, TypeDesc::Node("Node"));
    assert_eq!(insert.params[1].ty, TypeDesc::NullableNode("Node"));
    assert_eq!(insert.returns, TypeDesc::Node("Node"));
    assert_eq!(member("hasChildNodes", MemberKind::Method).required(), 0);
    assert_eq!(
        member("nodeType", MemberKind::Getter).returns,
        TypeDesc::U32
    );
    assert_eq!(
        member("parentNode", MemberKind::Getter).returns,
        TypeDesc::NullableNode("Node")
    );
    let set = member("textContent", MemberKind::Setter);
    assert_eq!(set.params[0].ty, TypeDesc::NullableString);
    assert_eq!(set.returns, TypeDesc::Undefined);
    let element = interface("Element");
    let set_attribute = element
        .members
        .iter()
        .find(|m| m.name == "setAttribute")
        .unwrap();
    assert_eq!(set_attribute.returns, TypeDesc::Undefined);
    assert_eq!(
        set_attribute
            .params
            .iter()
            .map(|p| p.ty)
            .collect::<Vec<_>>(),
        [TypeDesc::String, TypeDesc::String]
    );
    let data = interface("CharacterData")
        .members
        .iter()
        .find(|m| m.name == "data")
        .unwrap();
    // `[LegacyNullToEmptyString]`: read as a string.
    assert_eq!(data.returns, TypeDesc::String);
    // `[PutForwards=value]`: its setter takes a string.
    let class_list = |kind| {
        element
            .members
            .iter()
            .find(|m| m.name == "classList" && m.kind == kind)
            .unwrap()
    };
    assert_eq!(
        class_list(MemberKind::Getter).returns,
        TypeDesc::Node("DOMTokenList")
    );
    assert_eq!(
        class_list(MemberKind::Setter).params[0].ty,
        TypeDesc::String
    );
    // Value iterators, and named properties' anonymous operations.
    assert!(interface("NodeList").iterable && interface("DOMTokenList").iterable);
    assert!(!interface("HTMLCollection").iterable);
    let map = interface("DOMStringMap");
    assert!(map.override_builtins && !interface("NodeList").override_builtins);
    let named: Vec<_> = map.members.iter().map(|m| m.named).collect();
    assert_eq!(
        named,
        [
            Some(dom_api::Named::Getter),
            Some(dom_api::Named::Setter),
            Some(dom_api::Named::Deleter),
            Some(dom_api::Named::Names),
        ]
    );
    assert!(element.members.iter().all(|m| m.named.is_none()));
    let add = interface("DOMTokenList")
        .members
        .iter()
        .find(|m| m.name == "add")
        .unwrap();
    assert_eq!(add.params[0].ty, TypeDesc::Strings);
    assert_eq!(add.required(), 0);
}

struct Paths(Vec<(usize, usize, &'static str, MemberKind)>);

impl TypedVisitor for Paths {
    fn any<M: TypedMember>(&mut self) {
        self.0.push((M::INTERFACE, M::MEMBER, M::NAME, M::KIND));
    }
}

/// Each typed path's interface's and member's names, and the
/// `TypedVisitor` method it was visited by.
struct ByKind(Vec<(&'static str, &'static str, &'static str)>);

impl ByKind {
    fn push<M: TypedMember>(&mut self, method: &'static str) {
        self.0
            .push((INTERFACES[M::INTERFACE].name, M::NAME, method));
    }
}

impl TypedVisitor for ByKind {
    fn any<M: TypedMember>(&mut self) {
        unreachable!("every member's kind has its method");
    }
    fn getter<M: TypedMember>(&mut self) {
        self.push::<M>("getter");
    }
    fn setter<M: TypedMember>(&mut self) {
        self.push::<M>("setter");
    }
    fn method<M: TypedMember>(&mut self) {
        self.push::<M>("method");
    }
    fn static_member<M: TypedMember>(&mut self) {
        self.push::<M>("static_member");
    }
    fn cross_origin<M: TypedMember>(&mut self) {
        let accessor = match M::KIND {
            MemberKind::Getter => "cross_origin getter",
            MemberKind::Setter => "cross_origin setter",
            _ => "cross_origin method",
        };
        self.push::<M>(accessor);
    }
    fn constructor<M: TypedMember>(&mut self) {
        self.push::<M>("constructor");
    }
    fn legacy_factory<M: TypedMember>(&mut self) {
        self.push::<M>("legacy_factory");
    }
    fn indexed<M: TypedMember>(&mut self) {
        self.push::<M>("indexed");
    }
    fn indexed_setter<M: TypedMember>(&mut self) {
        self.push::<M>("indexed_setter");
    }
    fn named<M: TypedMember>(&mut self) {
        self.push::<M>("named");
    }
    fn pairs<M: TypedMember>(&mut self) {
        self.push::<M>("pairs");
    }
    fn setlike<M: TypedMember>(&mut self) {
        self.push::<M>("setlike");
    }
    fn observable<M: TypedMember>(&mut self) {
        self.push::<M>("observable");
    }
}

/// Each typed path is visited by its kind's method, as its description
/// says; the cross-origin ones are HTML's CrossOriginProperties' members
/// (a window's and a location's), no others.
#[test]
fn typed_paths_are_visited_by_their_kinds() {
    let mut by_kind = ByKind(Vec::new());
    dom_api::visit_typed(&mut by_kind);
    let mut expected = Vec::new();
    for desc in INTERFACES {
        for member in desc.members {
            let method = if member.pairs {
                "pairs"
            } else if member.setlike {
                "setlike"
            } else if member.named.is_some() {
                "named"
            } else if member.observable.is_some() {
                "observable"
            } else if member.indexed {
                "indexed"
            } else {
                match member.kind {
                    MemberKind::Constant(_) => continue,
                    MemberKind::Constructor => "constructor",
                    MemberKind::LegacyFactory => "legacy_factory",
                    MemberKind::IndexedSetter => "indexed_setter",
                    _ if member.is_static => "static_member",
                    MemberKind::Getter => "getter",
                    MemberKind::Setter => "setter",
                    MemberKind::Method => "method",
                }
            };
            expected.push((desc.name, member.name, method));
        }
    }
    let cross_origin: Vec<_> = by_kind
        .0
        .iter()
        .filter(|(_, _, method)| method.starts_with("cross_origin"))
        .copied()
        .collect();
    assert_eq!(
        cross_origin,
        [
            ("Window", "window", "cross_origin getter"),
            ("Window", "self", "cross_origin getter"),
            ("Window", "frames", "cross_origin getter"),
            ("Window", "length", "cross_origin getter"),
            ("Window", "top", "cross_origin getter"),
            ("Window", "opener", "cross_origin getter"),
            ("Window", "focus", "cross_origin method"),
            ("Window", "blur", "cross_origin method"),
            ("Window", "parent", "cross_origin getter"),
            ("Window", "location", "cross_origin getter"),
            ("Window", "location", "cross_origin setter"),
            ("Window", "postMessage", "cross_origin method"),
            ("Window", "close", "cross_origin method"),
            ("Window", "closed", "cross_origin getter"),
            ("Location", "href", "cross_origin setter"),
            ("Location", "replace", "cross_origin method"),
        ]
    );
    // The others, as their descriptions say.
    let regular: Vec<_> = by_kind
        .0
        .iter()
        .map(|&(interface, name, method)| {
            (
                interface,
                name,
                method.strip_prefix("cross_origin ").unwrap_or(method),
            )
        })
        .collect();
    assert_eq!(regular, expected);
}

/// Every member but a constant has one typed path, its interface and index
/// those of its description.
#[test]
fn every_member_but_constants_has_one_typed_path() {
    let mut paths = Paths(Vec::new());
    dom_api::visit_typed(&mut paths);
    let mut expected = Vec::new();
    for (interface, desc) in INTERFACES.iter().enumerate() {
        for (index, member) in desc.members.iter().enumerate() {
            if !matches!(member.kind, MemberKind::Constant(_)) {
                expected.push((interface, index, member.name, member.kind));
            }
        }
    }
    assert_eq!(paths.0, expected);
}

/// What a member's typed path says it takes and gives (`TypedMember::Args`,
/// `Ret`), as the table's descriptions of types.
trait ArgDescs {
    fn descs() -> Vec<TypeDesc>;
}

macro_rules! arg_descs {
    ($(($($t:ident),*))*) => {$(
        impl<$($t: dom_api::ArgType),*> ArgDescs for ($($t,)*) {
            fn descs() -> Vec<TypeDesc> {
                vec![$($t::DESC),*]
            }
        }
    )*};
}

// Up to `initMouseEvent`'s fifteen.
arg_descs! {
    ()
    (A0)
    (A0, A1)
    (A0, A1, A2)
    (A0, A1, A2, A3)
    (A0, A1, A2, A3, A4)
    (A0, A1, A2, A3, A4, A5)
    (A0, A1, A2, A3, A4, A5, A6)
    (A0, A1, A2, A3, A4, A5, A6, A7)
    (A0, A1, A2, A3, A4, A5, A6, A7, A8)
    (A0, A1, A2, A3, A4, A5, A6, A7, A8, A9)
    (A0, A1, A2, A3, A4, A5, A6, A7, A8, A9, A10)
    (A0, A1, A2, A3, A4, A5, A6, A7, A8, A9, A10, A11)
    (A0, A1, A2, A3, A4, A5, A6, A7, A8, A9, A10, A11, A12)
    (A0, A1, A2, A3, A4, A5, A6, A7, A8, A9, A10, A11, A12, A13)
    (A0, A1, A2, A3, A4, A5, A6, A7, A8, A9, A10, A11, A12, A13, A14)
    (A0, A1, A2, A3, A4, A5, A6, A7, A8, A9, A10, A11, A12, A13, A14, A15)
}

/// One row `for_each_member!` gave: the interface's and member's names,
/// the kind, the typed path's own constants and types, and the row's
/// class (`plain` or `object`).
type Row = (
    &'static str,
    &'static str,
    MemberKind,
    (usize, usize, &'static str, MemberKind),
    Vec<TypeDesc>,
    TypeDesc,
    &'static str,
);

fn row<M: TypedMember>(
    interface: &'static str,
    member: &'static str,
    kind: MemberKind,
    class: &'static str,
) -> Row
where
    M::Args: ArgDescs,
{
    (
        interface,
        member,
        kind,
        (M::INTERFACE, M::MEMBER, M::NAME, M::KIND),
        <M::Args as ArgDescs>::descs(),
        <M::Ret as dom_api::RetType>::DESC,
        class,
    )
}

/// Whether a type a plain member may take or give: a node, a string, a
/// number, a boolean.
fn is_plain(ty: TypeDesc) -> bool {
    match ty {
        TypeDesc::Node(interface) | TypeDesc::NullableNode(interface) => {
            interface_desc_node(interface)
        }
        // A function (an event handler's) a guest can't hold either.
        TypeDesc::Dictionary(_)
        | TypeDesc::DictOrBool(_)
        | TypeDesc::Callback(_)
        | TypeDesc::Function(_)
        | TypeDesc::Sequence(_)
        | TypeDesc::FrozenArray(_)
        | TypeDesc::Doubles
        | TypeDesc::Numbers
        | TypeDesc::FrozenStrings
        | TypeDesc::ObservableArray(_)
        | TypeDesc::Promise(_)
        | TypeDesc::Strings
        | TypeDesc::Slottables
        | TypeDesc::NodesOrStrings
        | TypeDesc::StringPairs => false,
        _ => true,
    }
}

/// A node interface's objects, which a guest holds: not a shadow root's,
/// which its kind (a fragment's) doesn't tell.
fn interface_desc_node(name: &str) -> bool {
    interface(name).node && name != "ShadowRoot"
}

/// `for_each_member!` names every typed path `visit_typed` visits, in the
/// same order, by its own interface, name and kind; each one's argument and
/// result types are its description's.
#[test]
fn for_each_member_lists_every_typed_path_with_its_types() {
    let mut rows: Vec<Row> = Vec::new();
    macro_rules! collect {
        ($interface:ident, $member:ident, $kind:ident, $path:ty, $class:ident) => {
            rows.push(row::<$path>(
                stringify!($interface),
                stringify!($member),
                MemberKind::$kind,
                stringify!($class),
            ));
        };
    }
    dom_api::for_each_member!(collect);

    let mut paths = Paths(Vec::new());
    dom_api::visit_typed(&mut paths);
    assert_eq!(rows.iter().map(|row| row.3).collect::<Vec<_>>(), paths.0);
    for (interface, member, kind, (index, at, name, path_kind), args, ret, class) in rows {
        let desc = &INTERFACES[index].members[at];
        // A raw name (`r#type`) is the table's own.
        let member = member.trim_start_matches("r#");
        // An anonymous indexed getter's (`#[indexed(getter)]`) or setter's
        // (`#[indexed(setter)]`) is empty.
        let name = if name.is_empty() {
            assert!(
                (desc.indexed || desc.kind == MemberKind::IndexedSetter) && desc.name.is_empty(),
                "{interface}.{member}"
            );
            member
        } else {
            name
        };
        assert_eq!(
            (interface, member, kind),
            (INTERFACES[index].name, name, path_kind)
        );
        // Plain: a node interface's member (not an element interface's),
        // not a constructor nor a static operation, of plain types only; an
        // attribute's setter its getter's type too (`[PutForwards]`).
        let getter = (kind == MemberKind::Setter).then(|| {
            INTERFACES[index]
                .members
                .iter()
                .find(|other| other.name == member && other.kind == MemberKind::Getter)
                .expect("a setter's getter")
                .returns
        });
        let plain = INTERFACES[index].node
            && INTERFACES[index].element.is_none()
            && interface != "ShadowRoot"
            && kind != MemberKind::Constructor
            && !desc.is_static
            && args
                .iter()
                .chain([&ret])
                .chain(getter.as_ref())
                .all(|ty| is_plain(*ty));
        assert_eq!(
            class,
            if plain { "plain" } else { "object" },
            "{interface}.{member}"
        );
        assert_eq!(
            args,
            desc.params.iter().map(|param| param.ty).collect::<Vec<_>>(),
            "{interface}.{member}"
        );
        // A setter's description says it returns nothing; its path's
        // result is `()`, which is.
        assert_eq!(ret, desc.returns, "{interface}.{member}");
    }
}

/// The `DOMException`s' names and legacy codes (WebIDL's table), and the
/// DOM's errors as them.
#[test]
fn exceptions_have_their_names_and_codes() {
    use dom_api::{ApiError, ExceptionName};
    let table = [
        (ExceptionName::HierarchyRequest, "HierarchyRequestError", 3),
        (ExceptionName::InvalidCharacter, "InvalidCharacterError", 5),
        (ExceptionName::NotFound, "NotFoundError", 8),
        (ExceptionName::Namespace, "NamespaceError", 14),
    ];
    for (name, string, code) in table {
        assert_eq!((name.name(), name.code()), (string, code));
    }
    assert_eq!(
        ApiError::from(dom::DomError::HierarchyRequest),
        ApiError::dom(ExceptionName::HierarchyRequest)
    );
    assert_eq!(
        ApiError::from(dom::DomError::NotFound),
        ApiError::dom(ExceptionName::NotFound)
    );
}

/// The tables worked out at compile time are the table's: an interface
/// accepts a kind exactly when some interface it is an ancestor of (or
/// is) lists it; a kind's wrapper is the interface listing it.
#[test]
fn the_compile_time_tables_are_the_tables() {
    let every = [
        NodeKind::Document,
        NodeKind::DocumentType,
        NodeKind::DocumentFragment,
        NodeKind::Element,
        NodeKind::Text,
        NodeKind::Comment,
        NodeKind::ProcessingInstruction,
    ];
    let ancestor_or_self = |ancestor: usize, mut at: usize| loop {
        if at == ancestor {
            return true;
        }
        match INTERFACES[at].parent {
            Some(parent) => {
                at = INTERFACES
                    .iter()
                    .position(|desc| desc.name == parent)
                    .unwrap()
            }
            None => return false,
        }
    };
    for (interface, desc) in INTERFACES.iter().enumerate() {
        for kind in every {
            let listed = INTERFACES.iter().enumerate().any(|(at, other)| {
                let has = other.kinds.contains(&kind)
                    || (kind == NodeKind::Element && other.element.is_some());
                has && ancestor_or_self(interface, at)
            });
            assert_eq!(
                dom_api::typed::accepts(interface, kind),
                listed,
                "{} {kind:?}",
                desc.name
            );
        }
    }
    for kind in every {
        let listing = INTERFACES
            .iter()
            .position(|desc| desc.kinds.contains(&kind))
            .unwrap();
        assert_eq!(dom_api::node_interface(kind), listing, "{kind:?}");
    }
}

/// A static operation and a regular one of the same name (`Response.json()`,
/// `response.json()`) are no overload's forms.
#[test]
fn a_static_and_a_regular_operation_are_no_overload() {
    let response = dom_api::declare::interface_index("Response");
    let members = dom_api::INTERFACES[response].members;
    let jsons: Vec<usize> = (0..members.len())
        .filter(|&index| members[index].name == "json")
        .collect();
    assert_eq!(jsons.len(), 2, "the static and the regular one");
    for index in jsons {
        assert!(
            !dom_api::declare::is_overload(response, index),
            "{}",
            members[index].is_static
        );
    }
}

/// `interface_of` must match `PointerEvent` before `MouseEvent` when wrapping
/// an uncached engine-created event, and `is_ui_event` must hold for it.
#[test]
fn pointer_event_interface_of_precedes_mouse_event() {
    let mut dom = crate::TestDom::new();
    dom.mutate(|cx| {
        let event = cx.create_event(
            dom::names::event::POINTERDOWN,
            dom::EventFlags::default(),
            None,
        );
        cx.set_pointer_event_data(
            event,
            None,
            &dom::MouseEventInfo::default(),
            None,
            &dom::PointerEventInfo::default(),
            dom::PointerEventLists::default(),
        );
        assert!(cx.is_ui_event(event));
        let index = dom_api::interface_of(&dom_api::ApiCx::new(cx), dom::ObjectRef::Event(event));
        assert_eq!(dom_api::INTERFACES[index].name, "PointerEvent");
    });
}

/// Trusted UI events (including `PointerEvent`) resolve `realm_document` to
/// their `view` window's document so subframe listeners see that frame's
/// constructors; untrusted events return `None` to keep their creator realm.
#[test]
fn trusted_ui_event_uses_view_document_as_realm() {
    let mut dom = crate::TestDom::new();
    dom.mutate(|cx| {
        let doc = cx.create_document(true);
        let window = cx.create_window(doc);
        let make = |trusted: bool| {
            let flags = dom::EventFlags {
                trusted,
                ..dom::EventFlags::default()
            };
            let event = cx.create_event(dom::names::event::POINTERDOWN, flags, None);
            cx.set_pointer_event_data(
                event,
                Some(window),
                &dom::MouseEventInfo::default(),
                None,
                &dom::PointerEventInfo::default(),
                dom::PointerEventLists::default(),
            );
            dom::ObjectRef::Event(event)
        };
        let trusted = make(true);
        let untrusted = make(false);
        assert!(
            dom_api::realm_document(cx, trusted).is_some_and(|found| elise::Gc::ptr_eq(found, doc))
        );
        assert!(dom_api::realm_document(cx, untrusted).is_none());
    });
}

/// `visit_interface(i, ...)` visits the exact same typed paths (in order) as
/// filtering `visit_typed` for interface `i`, and every compile-time
/// `InterfaceDesc` metadata field (`parent_index`, `has_constructor`,
/// `has_unforgeable`, `has_indexed_getter`, `indexed_ancestor`) matches the
/// table.
#[test]
fn visit_interface_and_compile_time_metadata_match_full_table() {
    let mut all_paths = Paths(Vec::new());
    dom_api::visit_typed(&mut all_paths);
    for (index, desc) in INTERFACES.iter().enumerate() {
        let mut single = Paths(Vec::new());
        dom_api::visit_interface(index, &mut single);
        let expected: Vec<_> = all_paths
            .0
            .iter()
            .copied()
            .filter(|&(iface, ..)| iface == index)
            .collect();
        assert_eq!(single.0, expected, "visit_interface({})", desc.name);

        let expected_parent = desc
            .parent
            .map(|parent| INTERFACES.iter().position(|d| d.name == parent).unwrap());
        assert_eq!(desc.parent_index, expected_parent, "{}", desc.name);
        assert_eq!(
            desc.has_constructor,
            desc.members
                .iter()
                .any(|m| m.kind == MemberKind::Constructor),
            "{}",
            desc.name
        );
        assert_eq!(
            desc.has_unforgeable,
            desc.members.iter().any(|m| m.unforgeable),
            "{}",
            desc.name
        );
        let has_indexed = desc.members.iter().any(|m| m.indexed);
        assert_eq!(desc.has_indexed_getter, has_indexed, "{}", desc.name);
        let mut expected_indexed_ancestor = None;
        if !has_indexed {
            let mut at = expected_parent;
            while let Some(ancestor) = at {
                if INTERFACES[ancestor].members.iter().any(|m| m.indexed) {
                    expected_indexed_ancestor = Some(ancestor);
                    break;
                }
                at = INTERFACES[ancestor].parent_index;
            }
        }
        assert_eq!(
            desc.indexed_ancestor, expected_indexed_ancestor,
            "{}",
            desc.name
        );
    }
    // Out-of-bounds interface index is a safe no-op.
    let mut empty = Paths(Vec::new());
    dom_api::visit_interface(INTERFACES.len(), &mut empty);
    assert!(empty.0.is_empty());
}

/// Every compile-time `TypedOverload` matches `dom_api::resolve_overload`
/// across all arities (`0..=MAX_ARITY + 2`) and all distinguishing interface
/// combinations, and the set of visited `TypedOverload`s matches every
/// `declare::is_overload` group in `INTERFACES`.
#[test]
fn compile_time_typed_overloads_match_resolve_overload() {
    use dom_api::{OverloadHost, OverloadInterface, TypedOverload};

    enum Outcome {
        Member(usize),
        Error(String),
    }

    struct ProbeHost {
        matched: &'static [OverloadInterface],
        outcome: Option<Outcome>,
    }

    impl OverloadHost for &mut ProbeHost {
        fn is_interface(&mut self, _index: usize, interface: OverloadInterface) -> bool {
            self.matched.contains(&interface)
        }
        fn call<M: TypedMember>(self) {
            assert!(self.outcome.is_none());
            self.outcome = Some(Outcome::Member(M::MEMBER));
        }
        fn throw_arity(self, name: &'static str, valid_arities: &'static str, given: usize) {
            assert!(self.outcome.is_none());
            self.outcome = Some(Outcome::Error(format!(
                "Failed to execute '{name}': Valid arities are: {valid_arities}, \
                 but {given} arguments provided."
            )));
        }
    }

    struct CheckOverloads {
        seen: Vec<(usize, usize, &'static str, MemberKind, bool)>,
    }

    impl TypedVisitor for CheckOverloads {
        fn overload<O: TypedOverload>(&mut self) {
            self.seen.push((
                O::INTERFACE,
                O::FIRST_MEMBER,
                O::NAME,
                O::KIND,
                O::IS_STATIC,
            ));
            let desc = INTERFACES[O::INTERFACE];
            let form_indices: Vec<usize> = desc
                .members
                .iter()
                .enumerate()
                .filter(|(_, m)| {
                    m.kind == O::KIND && m.is_static == O::IS_STATIC && m.name == O::NAME
                })
                .map(|(idx, _)| idx)
                .collect();
            assert!(
                form_indices.len() >= 2,
                "{}.{} must have at least 2 forms",
                desc.name,
                O::NAME
            );
            assert_eq!(form_indices[0], O::FIRST_MEMBER);
            let forms: Vec<&dom_api::Member> =
                form_indices.iter().map(|&idx| &desc.members[idx]).collect();
            let expected_len = forms.iter().map(|m| m.required()).min().unwrap();
            let expected_max = forms.iter().map(|m| m.params.len()).max().unwrap();
            assert_eq!(O::LENGTH, expected_len, "{}.{}", desc.name, O::NAME);
            assert_eq!(O::MAX_ARITY, expected_max, "{}.{}", desc.name, O::NAME);

            use OverloadInterface as Is;
            // What an argument is, and what it is taken for.
            let candidates: [(&[Is], &str); 7] = [
                (&[], "a number"),
                (&[Is::Uint8ClampedArray], "Uint8ClampedArray"),
                (&[Is::Path2d], "Path2D"),
                (&[Is::Blob], "Blob"),
                (&[Is::NullableArrayBufferView], "null"),
                (
                    &[Is::ArrayBufferView, Is::NullableArrayBufferView],
                    "ArrayBufferView",
                ),
                (&[Is::TexImageSource], "HTMLVideoElement"),
            ];
            for given in 0..=O::MAX_ARITY + 2 {
                for (matched, probe) in candidates {
                    let implements = |_, name: &str| name == probe;
                    let expected = dom_api::resolve_overload(&forms, given, implements);
                    let mut host = ProbeHost {
                        matched,
                        outcome: None,
                    };
                    O::dispatch(&mut host, given);
                    match (expected, host.outcome.expect("dispatch must resolve")) {
                        (Ok(form_pos), Outcome::Member(member)) => {
                            assert_eq!(
                                member,
                                form_indices[form_pos],
                                "{}.{} given={given} probe={probe:?}",
                                desc.name,
                                O::NAME
                            );
                        }
                        (Err(msg), Outcome::Error(actual)) => {
                            assert_eq!(
                                actual,
                                format!("Failed to execute '{}': {msg}", O::NAME),
                                "{}.{} given={given} probe={probe:?}",
                                desc.name,
                                O::NAME
                            );
                        }
                        (Ok(_), Outcome::Error(e)) => {
                            panic!(
                                "{}.{} given={given} unexpected error: {e}",
                                desc.name,
                                O::NAME
                            )
                        }
                        (Err(e), Outcome::Member(m)) => {
                            panic!(
                                "{}.{} given={given} expected error {e}, got member {m}",
                                desc.name,
                                O::NAME
                            )
                        }
                    }
                }
            }
        }
    }

    let mut check = CheckOverloads { seen: Vec::new() };
    dom_api::visit_typed(&mut check);
    assert!(check.seen.len() >= 30, "expected all overload sets visited");

    // Verify every `is_overload` group in `INTERFACES` was visited once.
    let mut expected_groups = Vec::new();
    for (iface, desc) in INTERFACES.iter().enumerate() {
        for (member, m) in desc.members.iter().enumerate() {
            if dom_api::declare::is_overload(iface, member)
                && !expected_groups.iter().any(|&(i, _, n, k, s)| {
                    i == iface && n == m.name && k == m.kind && s == m.is_static
                })
            {
                expected_groups.push((iface, member, m.name, m.kind, m.is_static));
            }
        }
    }
    assert_eq!(check.seen, expected_groups);
}
