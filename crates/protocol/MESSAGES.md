# 跨行程訊息總覽

本表由 `scripts/protocol_overview.py` 直接從 `crates/protocol/src/` 的頂層跨行程訊息 enum 與 `/// @boundary` 標註產生；修改訊息後執行 `python3 scripts/protocol_overview.py` 更新（CI 以 `--check` 驗證同步）。

大小為固定且不帶等待回答或狀態保留的訊息不需額外標註（表中顯示為預設 `fixed`）；帶變長欄位、`request_id` 或 IPC pipe／file handle 的訊息皆須具 `/// @boundary` 標註。

## 摘要

| 頂層 Enum | 方向 | 變體數 | 非預設標註數 | 含舊無界欄位 |
| --- | --- | ---: | ---: | ---: |
| `RendererMsg` | Browser -> Renderer | 93 | 61 | 20 |
| `CompositorMsg` | Browser/Viz -> Compositor | 5 | 2 | 1 |
| `RendererHostMsg` | Renderer -> Browser | 106 | 72 | 18 |
| `CompositorFrameSinkMsg` | Compositor -> Viz | 9 | 5 | 0 |
| `VizHostMsg` | Viz -> Browser | 14 | 5 | 0 |
| `ToGpu` | Browser -> GPU process | 9 | 2 | 0 |
| `FromBrowser` | Browser -> Renderer (Viz's way) | 3 | 1 | 0 |
| `VideoDecoderMsg` | Renderer -> GPU process (video) | 7 | 3 | 0 |
| `VideoDecoderClientMsg` | GPU process -> Renderer (video) | 4 | 0 | 0 |
| `GpuRasterMsg` | Renderer -> GPU process (tiles) | 11 | 7 | 0 |
| `GpuRasterClientMsg` | GPU process -> Renderer (tiles) | 2 | 0 | 0 |
| `WebGlMsg` | Renderer -> GPU process (WebGL) | 12 | 10 | 0 |
| `WebGlClientMsg` | GPU process -> Renderer (WebGL) | 5 | 2 | 0 |
| `IdbHostRequest` | Renderer -> Browser (IndexedDB) | 11 | 8 | 0 |
| `IdbClientEvent` | Browser -> Renderer (IndexedDB) | 12 | 11 | 0 |
| `AudioHostRequest` | Renderer -> Browser (audio) | 7 | 3 | 0 |
| `AudioClientEvent` | Browser -> Renderer (audio) | 5 | 3 | 0 |
| `BlobHostRequest` | Renderer -> Browser (Blob) | 4 | 3 | 2 |
| `BlobClientEvent` | Browser -> Renderer (Blob) | 2 | 2 | 1 |
| `WebSocketHostRequest` | Renderer -> Browser (WebSocket) | 6 | 3 | 0 |
| `WebSocketClientEvent` | Browser -> Renderer (WebSocket) | 4 | 3 | 0 |
| `BroadcastChannelHostRequest` | Renderer -> Browser (BroadcastChannel) | 3 | 2 | 0 |
| `BroadcastChannelEvent` | Browser -> Renderer (BroadcastChannel) | 2 | 1 | 0 |
| `WebDriverCommand` | Browser -> Renderer (WebDriver) | 15 | 14 | 14 |

## `RendererMsg`（Browser -> Renderer）

定義於 `crates/protocol/src/renderer.rs`。

| 訊息 | 大小 | 回答配對 | 留存狀態 | 授權來源 |
| --- | --- | --- | --- | --- |
| `CreateLocalRoot` | `bounded(64KiB)` | — | renderer-root | browser->renderer |
| `DestroyLocalRoot` | `bounded(64KiB)` | — | — | browser->renderer |
| `CreateRemoteFrame` | `bounded(64KiB)` | — | renderer-proxy | browser->renderer |
| `SwapLocalToRemote` | `bounded(64KiB)` | — | renderer-proxy | browser->renderer |
| `SwapRemoteToLocal` | `fixed` | — | — | — |
| `PortMessage` | `bounded(66MiB)` | — | — | browser->renderer |
| `PortClosed` | `fixed` | — | — | — |
| `RelayContent` | `pipe` | — | — | browser->renderer |
| `AudioChannel` | `fixed` | for RendererHostMsg::RequestAudioChannel | — | browser->renderer |
| `PortReleased` | `fixed` | — | — | — |
| `PortLane` | `fixed` | — | — | — |
| `UpdateOpener` | `fixed` | — | — | — |
| `RemoteMainFrameState` | `fixed` | — | — | — |
| `DeleteRemoteFrame` | `fixed` | — | — | — |
| `RetireFrameEpoch` | `fixed` | — | — | — |
| `DidUpdateReplicationState` | `bounded(64KiB)` | — | renderer-proxy | browser->renderer |
| `ChildFrameCrashed` | `fixed` | — | — | — |
| `PostMessageEvent` | `bounded(70MiB)` | — | — | browser->renderer |
| `RemoteFrameLoading` | `fixed` | — | — | — |
| `DispatchLoadEventForFrameOwner` | `fixed` | — | — | — |
| `SetRemoteFrameSurface` | `fixed` | — | — | — |
| `SetEmbedEpoch` | `fixed` | — | — | — |
| `CommitNavigation` | `legacy-unbounded+pipe` | RendererHostMsg::DidCommitNavigation | — | browser->renderer |
| `NavigationLoadCompleted` | `legacy-unbounded` | — | — | browser->renderer |
| `AddResourceTimingFromChild` | `struct-bounded` | — | — | browser->renderer |
| `NavigationDropped` | `fixed` | — | — | — |
| `AddMessageToConsole` | `legacy-unbounded` | — | — | browser->renderer |
| `CommitSameDocumentNavigation` | `legacy-unbounded` | RendererHostMsg::DidCommitSameDocumentNavigation/SameDocumentNavigationFailed | — | browser->renderer |
| `SetHistoryOffsetAndLength` | `fixed` | — | — | — |
| `ReceivedRedirect` | `legacy-unbounded` | RendererHostMsg::FollowRedirect | — | browser->renderer |
| `ContentSecurityPolicyViolations` | `bounded(69MiB)` | part of RendererHostMsg::FetchResource/DedicatedWorkerCreated's | — | browser->renderer |
| `FrameContentSecurityPolicyViolations` | `bounded(69MiB)` | — | — | browser->renderer |
| `ResourceResponse` | `legacy-unbounded` | for RendererHostMsg::FetchResource | — | browser->renderer |
| `ResourceResponseHead` | `legacy-unbounded+pipe` | for RendererHostMsg::FetchResource | — | browser->renderer |
| `ResourceComplete` | `legacy-unbounded` | for RendererHostMsg::FetchResource/FetchResourceSync/DedicatedWorkerCreated and RendererMsg::CreateSharedWorker | — | browser->renderer |
| `IndexedDb` | `bounded(68MiB)` | — | — | sub-protocol |
| `StorageEstimate` | `fixed` | for RendererHostMsg::EstimateStorage | — | browser->renderer |
| `Blob` | `legacy-unbounded` | — | — | sub-protocol |
| `WebSocket` | `bounded(128KiB+pipe)` | — | — | sub-protocol |
| `BroadcastChannel` | `bounded(69MiB)` | — | — | sub-protocol |
| `SyncResourceResponse` | `legacy-unbounded+pipe` | for RendererHostMsg::FetchResourceSync (sync) | — | browser->renderer |
| `DedicatedWorkerScript` | `legacy-unbounded+pipe` | for RendererHostMsg::DedicatedWorkerCreated | — | browser->renderer |
| `CreateSharedWorker` | `legacy-unbounded+pipe` | RendererHostMsg::SharedWorkerStarted/SharedWorkerScriptFailed | — | browser->renderer |
| `SharedWorkerConnect` | `fixed` | — | — | — |
| `TerminateSharedWorker` | `fixed` | — | — | — |
| `SharedWorkerError` | `fixed` | — | — | — |
| `SharedWorkerConnected` | `fixed` | — | — | — |
| `SharedWorkerContentSecurityPolicyViolations` | `bounded(69MiB)` | part of RendererHostMsg::ConnectSharedWorker's | — | browser->renderer |
| `StorageAreaOpened` | `bounded(20MiB)` | for RendererHostMsg::OpenStorageArea (sync) | — | browser->renderer |
| `NewWindowCreated` | `fixed` | for RendererHostMsg::CreateNewWindow (sync) | — | browser->renderer |
| `ModalDialogClosed` | `bounded(30KiB)` | for RendererHostMsg::RunModalDialog (sync) | — | browser->renderer |
| `Cookies` | `legacy-unbounded` | for RendererHostMsg::GetCookies (sync) | — | browser->renderer |
| `CookiesEnabled` | `fixed` | for RendererHostMsg::CookiesEnabled (sync) | — | browser->renderer |
| `FontFamily` | `legacy-unbounded` | for RendererHostMsg::GetFontFamily (sync) | — | browser->renderer |
| `FontFallback` | `legacy-unbounded` | for RendererHostMsg::GetFontFallback (sync) | — | browser->renderer |
| `FontFiles` | `legacy-unbounded+files` | for RendererHostMsg::GetFontFiles (sync) | — | browser->renderer |
| `FontUniqueName` | `fixed` | for RendererHostMsg::GetFontUniqueName (sync) | — | browser->renderer |
| `RequestFailed` | `fixed` | for any RendererHostMsg request, in its answer's place | — | browser->renderer |
| `StorageAreaChanged` | `bounded(48MiB)` | — | — | browser->renderer |
| `StorageAreaChangeFailed` | `bounded(32MiB)` | — | — | browser->renderer |
| `ClearMemoryCache` | `bounded(2MiB)` | — | — | browser->renderer |
| `UpdateVisualProperties` | `fixed` | — | — | — |
| `StopFrameLoading` | `fixed` | — | — | — |
| `UpdateScreenRects` | `fixed` | — | — | — |
| `RequestVisualState` | `fixed` | RendererHostMsg::VisualStateReady | — | browser->renderer |
| `RequestIdleFrame` | `fixed` | RendererHostMsg::IdleFrameReady | — | browser->renderer |
| `WebDriver` | `legacy-unbounded` | RendererHostMsg::WebDriverReply | — | browser->renderer |
| `DevToolsAttach` | `legacy-unbounded` | — | — | browser->renderer |
| `DevToolsDetach` | `legacy-unbounded` | — | — | browser->renderer |
| `DevToolsMessage` | `legacy-unbounded` | — | — | browser->renderer |
| `WasHidden` | `fixed` | — | — | — |
| `WasShown` | `fixed` | — | — | — |
| `SetFocus` | `fixed` | — | — | — |
| `ScrollRectToVisible` | `fixed` | — | — | — |
| `UpdateUserActivationState` | `fixed` | — | — | — |
| `SetFocusedFrame` | `fixed` | — | — | — |
| `ClearSelection` | `fixed` | none | — | browser->renderer |
| `AdvanceFocus` | `fixed` | RendererHostMsg::DidAdvanceFocus/AdvanceFocusIntoRemote | — | browser->renderer |
| `PopupMenuClosed` | `fixed` | — | — | — |
| `HitTestAt` | `fixed` | RendererHostMsg::HitTestResult | — | browser->renderer |
| `DeliverClipboardPaste` | `bounded` | RendererHostMsg::ClipboardPasteAck | — | browser->renderer |
| `EnterFullscreen` | `fixed` | none | — | browser->renderer |
| `FullscreenRejected` | `fixed` | none | — | browser->renderer |
| `ExitFullscreen` | `fixed` | none | — | browser->renderer |
| `StorageAccessResult` | `fixed` | for RendererHostMsg::HasStorageAccess/RequestStorageAccess | — | browser->renderer |
| `PermissionStatus` | `fixed` | for RendererHostMsg::QueryPermission | — | browser->renderer |
| `ClipboardTextWritten` | `fixed` | for RendererHostMsg::WriteClipboardText | — | browser->renderer |
| `ClipboardText` | `bounded` | for RendererHostMsg::ReadClipboardText | — | browser->renderer |
| `PermissionChanged` | `fixed` | none | — | browser->renderer |
| `DeliverReport` | `bounded(24KiB)` | RendererHostMsg::ReportDelivered | — | browser->renderer |
| `Shutdown` | `fixed` | — | — | — |
| `Unload` | `fixed` | — | — | — |
| `Crash` | `fixed` | — | — | — |

## `CompositorMsg`（Browser/Viz -> Compositor）

定義於 `crates/protocol/src/renderer.rs`。

| 訊息 | 大小 | 回答配對 | 留存狀態 | 授權來源 |
| --- | --- | --- | --- | --- |
| `SharedImagePixelsReturned` | `fixed` | — | — | — |
| `BeginFrame` | `fixed` | — | — | — |
| `HandleInputEvent` | `legacy-unbounded` | RendererHostMsg::InputEventAck | — | browser->renderer |
| `ContextLost` | `fixed` | — | — | — |
| `VideoFramesShown` | `bounded(21KiB)` | — | — | — |

## `RendererHostMsg`（Renderer -> Browser）

定義於 `crates/protocol/src/renderer.rs`。

| 訊息 | 大小 | 回答配對 | 留存狀態 | 授權來源 |
| --- | --- | --- | --- | --- |
| `RendererReady` | `fixed` | — | — | — |
| `DidCommitNavigation` | `bounded(2MiB)` | for RendererMsg::CommitNavigation | frame-tree | frame-owner |
| `DidCommitSameDocumentNavigation` | `legacy-unbounded` | — | session-history | frame-owner |
| `DidOpenDocumentInputStream` | `bounded(2MiB)` | — | session-history | frame-owner |
| `SameDocumentNavigationFailed` | `fixed` | — | — | — |
| `GoToEntryAtOffset` | `fixed` | — | — | — |
| `AckFrameLifecycleEpoch` | `fixed` | — | — | — |
| `NavigationCancellationWindowEnded` | `legacy-unbounded` | — | — | renderer-scope |
| `ExportPort` | `fixed` | — | — | — |
| `PostPortMessage` | `bounded(66MiB)` | — | port-router | port-owner |
| `ReleasePort` | `fixed` | — | — | — |
| `PortLaneLeft` | `fixed` | — | — | — |
| `PortReleaseMessage` | `bounded(66MiB)` | part of RendererMsg::PortReleased's | port-router | port-owner |
| `PortReleaseDone` | `fixed` | for RendererMsg::PortReleased | — | port-owner |
| `ClosePort` | `fixed` | — | — | — |
| `AckPortEpoch` | `fixed` | — | — | — |
| `DidChangeOpener` | `fixed` | — | — | — |
| `RouteCloseEvent` | `fixed` | — | — | — |
| `FocusPage` | `fixed` | — | — | — |
| `DidFocusRemoteFrame` | `fixed` | — | — | — |
| `DidChangeName` | `bounded(64KiB)` | — | frame-tree | frame-owner |
| `UpdateState` | `bounded(fixed)` | — | history | frame-owner |
| `StopLoading` | `fixed` | — | — | — |
| `BeginNavigation` | `legacy-unbounded` | RendererMsg::CommitNavigation/NavigationDropped | nav-request | frame-owner |
| `OpenUrl` | `bounded(2MiB)` | — | — | frame-owner |
| `CreateNewWindow` | `legacy-unbounded` | RendererMsg::NewWindowCreated (sync) | popup-blocker | frame-owner |
| `RunModalDialog` | `bounded(60KiB)` | RendererMsg::ModalDialogClosed (sync) | javascript-dialog | frame-owner |
| `RequestClose` | `fixed` | — | — | — |
| `RequestFocus` | `fixed` | — | — | — |
| `DidCreateChildFrame` | `bounded` | — | frame-tree | frame-owner |
| `DidChangeFramePolicy` | `bounded` | — | frame-tree | frame-owner |
| `DidUpdateReferrerPolicy` | `fixed` | — | — | — |
| `DidAddContentSecurityPolicies` | `bounded(2MiB)` | — | frame-tree | frame-owner |
| `DidChangeSrcDoc` | `bounded(16MiB)` | — | frame-tree | frame-owner |
| `RouteMessageEvent` | `bounded(70MiB)` | — | — | frame-owner |
| `DidDetachFrame` | `fixed` | — | — | — |
| `SetCursor` | `fixed` | — | — | — |
| `ShowPopupMenu` | `legacy-unbounded` | RendererMsg::PopupMenuClosed | popup-menu | renderer-scope |
| `HidePopupMenu` | `fixed` | — | — | — |
| `TakeFocus` | `fixed` | — | — | — |
| `DidFocusFrame` | `fixed` | — | — | — |
| `FocusRemoteFrame` | `fixed` | — | — | — |
| `AdvanceFocusIntoRemote` | `fixed` | for RendererMsg::AdvanceFocus | — | frame-owner |
| `DidAdvanceFocus` | `fixed` | for RendererMsg::AdvanceFocus | — | renderer-scope |
| `InputEventAck` | `fixed` | — | — | — |
| `ScrollRectToVisibleInParent` | `fixed` | — | — | — |
| `UpdateUserActivationState` | `fixed` | none | frame-tree | renderer-frame |
| `RequestFullscreen` | `fixed` | RendererMsg::EnterFullscreen/FullscreenRejected | frame-tree | renderer-frame |
| `ExitFullscreen` | `fixed` | RendererMsg::ExitFullscreen | frame-tree | renderer-frame |
| `DidExitFullscreenLocal` | `fixed` | none | frame-tree | renderer-frame |
| `HasStorageAccess` | `fixed` | RendererMsg::StorageAccessResult | frame-tree | renderer-frame |
| `RequestStorageAccess` | `fixed` | RendererMsg::StorageAccessResult | frame-tree | renderer-frame |
| `QueryPermission` | `fixed` | RendererMsg::PermissionStatus | none | renderer-frame |
| `UpdateTitle` | `bounded(12KiB)` | — | frame-tree | renderer-scope |
| `FetchResource` | `legacy-unbounded` | RendererMsg::ResourceResponse/ResourceResponseHead | loader-table | loader-origin |
| `CancelResource` | `fixed` | none | — | renderer-scope |
| `FollowRedirect` | `fixed` | for RendererMsg::ReceivedRedirect | — | renderer-scope |
| `FetchResourceSync` | `legacy-unbounded` | RendererMsg::SyncResourceResponse (sync) | loader-table | loader-origin |
| `CancelSyncResource` | `fixed` | none | — | renderer-scope |
| `DedicatedWorkerCreated` | `legacy-unbounded` | RendererMsg::DedicatedWorkerScript | worker-table | loader-origin |
| `DedicatedWorkerGone` | `fixed` | — | — | — |
| `ConnectSharedWorker` | `legacy-unbounded` | RendererMsg::SharedWorkerConnected/SharedWorkerError | worker-table | loader-origin |
| `SharedWorkerStarted` | `fixed` | — | — | — |
| `SharedWorkerScriptFailed` | `fixed` | — | — | — |
| `SharedWorkerGone` | `fixed` | — | — | — |
| `SharedWorkerContentSecurityPolicyViolations` | `bounded(69MiB)` | none | — | renderer-scope |
| `ScriptPaused` | `fixed` | — | — | — |
| `RegisterBlobUrl` | `legacy-unbounded` | — | blob-registry | loader-origin |
| `OpenStorageArea` | `fixed` | RendererMsg::StorageAreaOpened (sync) | dom-storage | frame-owner |
| `GetCookies` | `bounded(2MiB)` | RendererMsg::Cookies (sync) | — | loader-origin |
| `SetCookie` | `legacy-unbounded` | — | cookie-jar | loader-origin |
| `CookiesEnabled` | `bounded(2MiB)` | RendererMsg::CookiesEnabled (sync) | — | loader-origin |
| `GetFontFamily` | `fixed` | RendererMsg::FontFamily (sync) | — | renderer-scope |
| `GetFontFallback` | `fixed` | RendererMsg::FontFallback (sync) | — | renderer-scope |
| `GetFontFiles` | `legacy-unbounded` | RendererMsg::FontFiles (sync) | — | renderer-scope |
| `GetFontUniqueName` | `legacy-unbounded` | RendererMsg::FontUniqueName (sync) | — | renderer-scope |
| `ChangeStorage` | `bounded(34MiB)` | — | dom-storage | renderer-scope |
| `ForgetStorageAreas` | `fixed` | — | — | — |
| `IndexedDb` | `bounded(68MiB)` | — | — | sub-protocol |
| `EstimateStorage` | `fixed` | RendererMsg::StorageEstimate | none | loader-origin |
| `Blob` | `legacy-unbounded` | — | — | sub-protocol |
| `WebSocket` | `bounded(2MiB+128KiB)` | — | — | sub-protocol |
| `BroadcastChannel` | `bounded(66MiB)` | — | — | sub-protocol |
| `RevokeBlobUrl` | `bounded(2MiB)` | — | — | loader-origin |
| `DidFinishLoad` | `bounded(256KiB)` | — | — | renderer-scope |
| `ReftestWaitEnded` | `fixed` | — | — | — |
| `TestharnessResults` | `legacy-unbounded` | — | — | web-tests-only |
| `HitTestResult` | `fixed` | for RendererMsg::HitTestAt | — | renderer-scope |
| `RequestClipboardPaste` | `fixed` | RendererMsg::DeliverClipboardPaste | — | clipboard-token |
| `ClipboardPasteAck` | `fixed` | for RendererMsg::DeliverClipboardPaste | — | clipboard-token |
| `WriteClipboard` | `bounded` | — | — | clipboard-token |
| `WriteClipboardText` | `bounded` | RendererMsg::ClipboardTextWritten | none | renderer-frame |
| `ReadClipboardText` | `fixed` | RendererMsg::ClipboardText | tab-clipboard-read | renderer-frame |
| `UpdateTextInputState` | `fixed` | — | tab-input-state | renderer-scope |
| `SelectionFocusClaimed` | `fixed` | — | tab-selection-owner | renderer-scope |
| `IdleFrameReady` | `fixed` | for RendererMsg::RequestIdleFrame | — | renderer-scope |
| `VisualStateReady` | `fixed` | for RendererMsg::RequestVisualState | — | renderer-scope |
| `WebDriverReply` | `legacy-unbounded` | for RendererMsg::WebDriver | — | renderer-scope |
| `DevToolsMessage` | `legacy-unbounded` | — | — | devtools-session |
| `DevToolsSessionState` | `legacy-unbounded` | — | devtools-session | devtools-session |
| `SynchronizeChildVisualProperties` | `fixed` | — | — | — |
| `ReportDelivered` | `fixed` | for RendererMsg::DeliverReport | — | renderer-scope |
| `QueueReport` | `bounded(24KiB)` | — | — | loader-origin |
| `RequestAudioChannel` | `fixed` | RendererMsg::AudioChannel | audio-client | renderer-scope |
| `RendererGone` | `fixed` | — | — | — |
| `RequestFailed` | `fixed` | for any RendererMsg request, in its answer's place | — | renderer-scope |

## `CompositorFrameSinkMsg`（Compositor -> Viz）

定義於 `crates/protocol/src/viz.rs`。

| 訊息 | 大小 | 回答配對 | 留存狀態 | 授權來源 |
| --- | --- | --- | --- | --- |
| `SubmitCompositorFrame` | `bounded(89MiB)` | — | viz-surface | sink-grants |
| `SetNeedsBeginFrame` | `fixed` | — | — | — |
| `DidNotProduceFrame` | `fixed` | — | — | — |
| `CreateSharedImage` | `region(16MiB)` | — | viz-surface | sink-grants |
| `CreateDecodedImage` | `fixed` | — | viz-surface | sink-grants |
| `CreateWebGlImage` | `fixed` | — | viz-surface | sink-grants |
| `DestroySharedImage` | `fixed` | — | — | — |
| `SetVideoFrames` | `bounded(1KiB)` | — | viz-surface | sink-grants |
| `RemoveVideo` | `fixed` | — | — | — |

## `VizHostMsg`（Viz -> Browser）

定義於 `crates/protocol/src/viz.rs`。

| 訊息 | 大小 | 回答配對 | 留存狀態 | 授權來源 |
| --- | --- | --- | --- | --- |
| `FirstSurfaceActivation` | `fixed` | — | — | — |
| `FrameTokenChanged` | `fixed` | — | — | — |
| `AggregatedHitTestRegionListUpdated` | `bounded(676KiB)` | — | none | gpu-process |
| `BadMessage` | `fixed` | — | — | — |
| `CopyOutputResult` | `bounded(128MiB)` | — | none | gpu-process |
| `GpuFailed` | `bounded(1KiB)` | — | none | gpu-process |
| `GpuInfo` | `bounded(5KiB)` | — | none | gpu-process |
| `CaLayerParams` | `fixed` | — | — | — |
| `NeedsVSync` | `fixed` | — | — | — |
| `DecodesVideos` | `fixed` | — | — | — |
| `OpensWebGl` | `fixed` | — | — | — |
| `AsksForWebGl` | `fixed` | VizMsg::AnswersWebGl | webgl-context | gpu-process |
| `WebGlBroke` | `fixed` | — | — | — |
| `WebGlGone` | `fixed` | — | — | — |

## `ToGpu`（Browser -> GPU process）

定義於 `crates/protocol/src/gpu_channel.rs`。

| 訊息 | 大小 | 回答配對 | 留存狀態 | 授權來源 |
| --- | --- | --- | --- | --- |
| `FrameSink` | `bounded(89MiB)` | — | viz-surface | browser |
| `CreateSharedImage` | `bounded(16MiB)` | — | viz-surface | browser |
| `Display` | `fixed` | — | — | — |
| `RegisterFrameSinkId` | `fixed` | — | — | — |
| `InvalidateFrameSinkId` | `fixed` | — | — | — |
| `RegisterFrameSinkHierarchy` | `fixed` | — | — | — |
| `UnregisterFrameSinkHierarchy` | `fixed` | — | — | — |
| `Grant` | `fixed` | — | — | — |
| `AnswersWebGl` | `fixed` | — | — | — |

## `FromBrowser`（Browser -> Renderer (Viz's way)）

定義於 `crates/protocol/src/frame_sink_channel.rs`。

| 訊息 | 大小 | 回答配對 | 留存狀態 | 授權來源 |
| --- | --- | --- | --- | --- |
| `Channel` | `fixed` | — | — | browser->renderer |
| `GrantsUpTo` | `fixed` | — | — | — |
| `ViaBrowser` | `fixed` | — | — | — |

## `VideoDecoderMsg`（Renderer -> GPU process (video)）

定義於 `crates/protocol/src/video_decoder.rs`。

| 訊息 | 大小 | 回答配對 | 留存狀態 | 授權來源 |
| --- | --- | --- | --- | --- |
| `Create` | `bounded(64KiB)` | none | video-decoder | none |
| `Decode` | `bounded(16MiB)` | VideoDecoderClientMsg::Taken | video-decoder | none |
| `Finish` | `fixed` | — | — | — |
| `Reset` | `fixed` | — | — | — |
| `Release` | `fixed` | — | — | — |
| `Read` | `fixed` | PictureSamples | none | none |
| `Close` | `fixed` | — | — | — |

## `VideoDecoderClientMsg`（GPU process -> Renderer (video)）

定義於 `crates/protocol/src/video_decoder.rs`。

| 訊息 | 大小 | 回答配對 | 留存狀態 | 授權來源 |
| --- | --- | --- | --- | --- |
| `Taken` | `fixed` | — | — | — |
| `Picture` | `fixed` | — | — | — |
| `Finished` | `fixed` | — | — | — |
| `Lost` | `fixed` | — | — | — |

## `GpuRasterMsg`（Renderer -> GPU process (tiles)）

定義於 `crates/protocol/src/gpu_raster.rs`。

| 訊息 | 大小 | 回答配對 | 留存狀態 | 授權來源 |
| --- | --- | --- | --- | --- |
| `Begin` | `fixed` | — | — | — |
| `LetGoOfImages` | `bounded(20KiB)` | — | none | renderer->gpu |
| `Images` | `region(256KiB)` | — | raster-images | renderer->gpu |
| `Draw` | `region(16MiB)` | — | viz-surface | sink-grants |
| `Read` | `fixed` | CanvasRows | none | renderer->gpu |
| `WebGl` | `fixed` | — | viz-surface | renderer->gpu |
| `ForWebGl` | `fixed` | — | webgl-context | renderer->gpu |
| `Present` | `fixed` | — | viz-surface | renderer->gpu |
| `DestroyPicture` | `fixed` | — | — | — |
| `DestroyPictures` | `fixed` | — | — | — |
| `LetGo` | `fixed` | — | — | — |

## `GpuRasterClientMsg`（GPU process -> Renderer (tiles)）

定義於 `crates/protocol/src/gpu_raster.rs`。

| 訊息 | 大小 | 回答配對 | 留存狀態 | 授權來源 |
| --- | --- | --- | --- | --- |
| `On` | `fixed` | — | — | — |
| `Off` | `fixed` | — | — | — |

## `WebGlMsg`（Renderer -> GPU process (WebGL)）

定義於 `crates/protocol/src/webgl.rs`。

| 訊息 | 大小 | 回答配對 | 留存狀態 | 授權來源 |
| --- | --- | --- | --- | --- |
| `Create` | `fixed` | WebGlClientMsg::Answer | webgl-context | none |
| `Commands` | `bounded(8MiB)` | WebGlClientMsg::Taken | webgl-context | none |
| `Video` | `fixed` | WebGlClientMsg::Taken | webgl-context | none |
| `Canvas` | `fixed` | WebGlClientMsg::Taken | webgl-context | none |
| `Show` | `fixed` | WebGlClientMsg::Taken | webgl-context | none |
| `Copy` | `fixed` | WebGlClientMsg::Taken | webgl-context | none |
| `Present` | `fixed` | WebGlClientMsg::Taken | webgl-context | none |
| `Submit` | `fixed` | WebGlClientMsg::Taken | webgl-context | none |
| `ReadPresented` | `fixed` | WebGlClientMsg::Presented | none | none |
| `Ask` | `fixed` | WebGlClientMsg::Answer | none | none |
| `Finish` | `fixed` | — | — | — |
| `Close` | `fixed` | — | — | — |

## `WebGlClientMsg`（GPU process -> Renderer (WebGL)）

定義於 `crates/protocol/src/webgl.rs`。

| 訊息 | 大小 | 回答配對 | 留存狀態 | 授權來源 |
| --- | --- | --- | --- | --- |
| `Taken` | `fixed` | — | — | — |
| `Answer` | `bounded(44MiB)` | none | none | none |
| `Presented` | `bounded(8MiB)` | none | none | none |
| `Lost` | `fixed` | — | — | — |
| `Blocked` | `fixed` | — | — | — |

## `IdbHostRequest`（Renderer -> Browser (IndexedDB)）

定義於 `crates/protocol/src/indexed_db.rs`。

| 訊息 | 大小 | 回答配對 | 留存狀態 | 授權來源 |
| --- | --- | --- | --- | --- |
| `Databases` | `fixed` | IdbClientEvent::DatabasesResult | — | loader-origin |
| `Open` | `bounded(192KiB)` | IdbClientEvent::OpenSuccess/OpenError | idb-conn | loader-origin |
| `DeleteDatabase` | `bounded(192KiB)` | IdbClientEvent::DeleteSuccess/DeleteError | — | loader-origin |
| `AckVersionChange` | `fixed` | for IdbClientEvent::VersionChange | — | loader-origin |
| `CloseConnection` | `fixed` | — | — | — |
| `BeginTransaction` | `bounded(1MiB)` | IdbClientEvent::TransactionComplete/TransactionAbort | idb-tx | loader-origin |
| `SubmitOp` | `bounded(68MiB)` | IdbClientEvent::OpResult | idb-tx | loader-origin |
| `CommitTransaction` | `fixed` | — | — | — |
| `AbortTransaction` | `bounded(512B)` | — | — | loader-origin |
| `ForgetScope` | `fixed` | — | — | — |
| `AckResults` | `fixed` | — | — | renderer-scope |

## `IdbClientEvent`（Browser -> Renderer (IndexedDB)）

定義於 `crates/protocol/src/indexed_db.rs`。

| 訊息 | 大小 | 回答配對 | 留存狀態 | 授權來源 |
| --- | --- | --- | --- | --- |
| `DatabasesResult` | `bounded(4MiB)` | for IdbHostRequest::Databases | — | browser->renderer |
| `VersionChange` | `fixed` | IdbHostRequest::AckVersionChange | — | browser->renderer |
| `Blocked` | `fixed` | for IdbHostRequest::Open/DeleteDatabase | — | browser->renderer |
| `UpgradeNeeded` | `bounded(4MiB)` | for IdbHostRequest::Open | — | browser->renderer |
| `OpenSuccess` | `bounded(4MiB)` | for IdbHostRequest::Open | — | browser->renderer |
| `OpenError` | `bounded(512B)` | for IdbHostRequest::Open | — | browser->renderer |
| `DeleteSuccess` | `fixed` | for IdbHostRequest::DeleteDatabase | — | browser->renderer |
| `DeleteError` | `bounded(512B)` | for IdbHostRequest::DeleteDatabase | — | browser->renderer |
| `OpResult` | `bounded(68MiB)` | for IdbHostRequest::SubmitOp | — | browser->renderer |
| `TransactionComplete` | `fixed` | for IdbHostRequest::BeginTransaction | — | browser->renderer |
| `TransactionAbort` | `bounded(512B)` | for IdbHostRequest::BeginTransaction | — | browser->renderer |
| `ConnectionClosed` | `fixed` | — | — | — |

## `AudioHostRequest`（Renderer -> Browser (audio)）

定義於 `crates/protocol/src/audio.rs`。

| 訊息 | 大小 | 回答配對 | 留存狀態 | 授權來源 |
| --- | --- | --- | --- | --- |
| `Open` | `fixed` | none | audio-stream | none |
| `Play` | `fixed` | — | — | — |
| `Pause` | `fixed` | — | — | — |
| `Flush` | `fixed` | — | — | — |
| `SetVolume` | `fixed` | none | none | none |
| `Data` | `bounded(240KiB)` | none | audio-stream | asked |
| `Close` | `fixed` | — | — | — |

## `AudioClientEvent`（Browser -> Renderer (audio)）

定義於 `crates/protocol/src/audio.rs`。

| 訊息 | 大小 | 回答配對 | 留存狀態 | 授權來源 |
| --- | --- | --- | --- | --- |
| `Ask` | `fixed` | AudioHostRequest::Data | none | browser->renderer |
| `Playing` | `fixed` | none | none | browser->renderer |
| `Stopped` | `fixed` | none | none | browser->renderer |
| `NoRoom` | `fixed` | — | — | — |
| `Room` | `fixed` | — | — | — |

## `BlobHostRequest`（Renderer -> Browser (Blob)）

定義於 `crates/protocol/src/blob.rs`。

| 訊息 | 大小 | 回答配對 | 留存狀態 | 授權來源 |
| --- | --- | --- | --- | --- |
| `Register` | `legacy-unbounded` | — | blob-registry | renderer-scope |
| `Read` | `fixed` | BlobClientEvent::ReadStarted | — | renderer-scope |
| `Drop` | `fixed` | — | — | — |
| `AcquireTestBlob` | `legacy-unbounded` | BlobClientEvent::TestBlobAcquired | — | web-tests-only |

## `BlobClientEvent`（Browser -> Renderer (Blob)）

定義於 `crates/protocol/src/blob.rs`。

| 訊息 | 大小 | 回答配對 | 留存狀態 | 授權來源 |
| --- | --- | --- | --- | --- |
| `ReadStarted` | `pipe` | for BlobHostRequest::Read | — | browser->renderer |
| `TestBlobAcquired` | `legacy-unbounded` | for BlobHostRequest::AcquireTestBlob | — | browser->renderer |

## `WebSocketHostRequest`（Renderer -> Browser (WebSocket)）

定義於 `crates/protocol/src/websocket.rs`。

| 訊息 | 大小 | 回答配對 | 留存狀態 | 授權來源 |
| --- | --- | --- | --- | --- |
| `Open` | `bounded(2MiB+128KiB)` | WebSocketClientEvent::Closed | ws-conn | loader-origin |
| `SendChunk` | `bounded(256KiB)` | — | ws-conn | renderer-scope |
| `Close` | `bounded(123B)` | — | ws-conn | renderer-scope |
| `Abort` | `fixed` | — | — | — |
| `AckEpoch` | `fixed` | — | — | — |
| `WorkerDone` | `fixed` | — | — | — |

## `WebSocketClientEvent`（Browser -> Renderer (WebSocket)）

定義於 `crates/protocol/src/websocket.rs`。

| 訊息 | 大小 | 回答配對 | 留存狀態 | 授權來源 |
| --- | --- | --- | --- | --- |
| `Opened` | `bounded(128KiB+pipe)` | — | — | browser->renderer |
| `SendAck` | `fixed` | — | — | — |
| `Closing` | `bounded(123B)` | — | — | browser->renderer |
| `Closed` | `bounded(123B)` | — | — | browser->renderer |

## `BroadcastChannelHostRequest`（Renderer -> Browser (BroadcastChannel)）

定義於 `crates/protocol/src/broadcast_channel.rs`。

| 訊息 | 大小 | 回答配對 | 留存狀態 | 授權來源 |
| --- | --- | --- | --- | --- |
| `Register` | `bounded(65KiB)` | — | bc-registry | loader-origin |
| `PostMessage` | `bounded(66MiB)` | — | none | renderer-scope |
| `Unregister` | `fixed` | — | — | — |

## `BroadcastChannelEvent`（Browser -> Renderer (BroadcastChannel)）

定義於 `crates/protocol/src/broadcast_channel.rs`。

| 訊息 | 大小 | 回答配對 | 留存狀態 | 授權來源 |
| --- | --- | --- | --- | --- |
| `Deliver` | `bounded(69MiB)` | — | none | browser->renderer |
| `ReleaseLocalAttachment` | `fixed` | — | — | — |

## `WebDriverCommand`（Browser -> Renderer (WebDriver)）

定義於 `crates/protocol/src/webdriver.rs`。

| 訊息 | 大小 | 回答配對 | 留存狀態 | 授權來源 |
| --- | --- | --- | --- | --- |
| `ExecuteScript` | `legacy-unbounded` | RendererHostMsg::WebDriverReply | — | browser->renderer |
| `FindElements` | `legacy-unbounded` | RendererHostMsg::WebDriverReply | — | browser->renderer |
| `ElementRect` | `legacy-unbounded` | RendererHostMsg::WebDriverReply | — | browser->renderer |
| `ElementTagName` | `legacy-unbounded` | RendererHostMsg::WebDriverReply | — | browser->renderer |
| `ElementAttribute` | `legacy-unbounded` | RendererHostMsg::WebDriverReply | — | browser->renderer |
| `ElementProperty` | `legacy-unbounded` | RendererHostMsg::WebDriverReply | — | browser->renderer |
| `SwitchToFrame` | `legacy-unbounded` | RendererHostMsg::WebDriverReply | — | browser->renderer |
| `ElementClickPoint` | `legacy-unbounded` | RendererHostMsg::WebDriverReply | — | browser->renderer |
| `ElementScreenshotRect` | `legacy-unbounded` | RendererHostMsg::WebDriverReply | — | browser->renderer |
| `FrameViewport` | `fixed` | — | — | — |
| `ElementSendKeys` | `legacy-unbounded` | RendererHostMsg::WebDriverReply | — | browser->renderer |
| `Probe` | `legacy-unbounded` | RendererHostMsg::WebDriverReply | — | browser->renderer |
| `ScrollIntoViewIfNeeded` | `legacy-unbounded` | RendererHostMsg::WebDriverReply | — | browser->renderer |
| `RemoteFrameViewport` | `legacy-unbounded` | RendererHostMsg::WebDriverReply | — | browser->renderer |
| `ElementClear` | `legacy-unbounded` | RendererHostMsg::WebDriverReply | — | browser->renderer |
