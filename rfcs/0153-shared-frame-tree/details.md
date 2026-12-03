# RFC 0153 的細節

支撐 `README.md` 的盤點和比較。數字是 2026-12-03 在 `main` 上數的。

## 現況

### frame 樹記在哪裡

| 記錄 | 在哪裡 | 在不在 GC 的 heap 上 | 記了什麼 |
| --- | --- | --- | --- |
| `Frames`：`PageData`、`LocalRootData`、`Frame`、`RemoteFrame` | `crates/dom_js/src/frames.rs` | 不在（`Vec`，用 `FrameId` 或 token 線性找） | page 的 focused、hidden、related；local root 的 token、是不是 main frame、遠端的 parent、host 的物件；frame 的 parent、owner、文件、token、導覽；遠端 frame 的 parent、owner、複製的狀態、surface、是否 crash |
| `<iframe>` 的 `content_document`、`remote_window`，文件的 owner、page 的編號、focused frame | `crates/dom/src/frame.rs`、`crates/dom/src/style.rs` | 在 | iframe 對到哪個文件或遠端 window；文件的 iframe 是誰 |
| `RemoteWindow` | `crates/dom/src/remote_window.rs` | 在 | 遠端 frame 的 parent、owner、children、name、origin、opener、是否在載入、是否 detached |

重複的部分：遠端 frame 的 parent、owner、name、origin 在 `RemoteFrame` 和 `RemoteWindow` 各一份；local frame 的 owner 和文件在 `Frame` 和 iframe 的資料各一份；page 的 focused、hidden 在 `PageData` 和每個 `Window` 各一份。

### `dom_js` 的表裡 V8 專屬的欄位

| 結構 | V8 專屬的欄位 | 其他 |
| --- | --- | --- |
| `Frame` | `context`（`v8::Global<v8::Context>`）、`modules`（realm 的 module map） | `id`、`local_root`、`page`、兩個 token、`document`、`parent`、`owner`、`initial`、`loader`、`navigation`、title 的兩個 |
| `LocalRootData` | `context_group`（inspector 的，型別是 `i32`） | token、`is_main_frame`、`remote_parent`、`replication`、`replaces`、`opener`、`event_handler`、`load_sink`、`client`、`storage_host`、`input_monitor` 等 |
| `RemoteFrame` | 無（`window` 是 `Persistent<dom::RemoteWindow>`） | 全部 |
| `PageData` | 無 | 全部 |

結構和 `Frames` 的方法到 `impl Frame` 結束約 830 行（檔案 2875 行）。

### 和 V8 混寫的操作

都在 `crates/dom_js/src/frames.rs`，拿 V8 的 scope：

| 操作 | 大約行數 | V8 專屬的步驟 |
| --- | --- | --- |
| `create_child` | 190 | 取 stack 判斷是不是 script 建的、建 realm、security token、inspector 的 `realm_created` |
| `open_window` | 180 | 建 realm、token |
| `navigate_child`、`navigate`、`frame_policy_changed` | 245 | 沒有逐行算 |
| `unload_child`、`discard_child`、`discard_remote_child`、`discard_descendants` | 180 | 清掉 detached 的 realm 的 token |
| `create_remote_frame`、`delete_remote_frame` | 90 | 遠端 window 的 global proxy |
| `swap_local_to_remote`、`swap_remote_to_local` | 260 | global proxy 的身分交接 |
| opener 的搬移（`retarget_openers`、`set_frame_opener`、`clear_openers_to`） | 150 | 沒有逐行算 |

合計約 1300 行。「V8 專屬的大約三成」是從 `create_child` 讀出來的，其他的沒有逐個算；原型會給 `create_child` 和 `swap_local_to_remote` 兩個的實際比例。

### `dom_wasm` 沒有實作的方法

`ScriptEngine`（`crates/dom_api/src/engine.rs`）有 147 個方法，43 個只有 `dom_js` 實作、`dom_wasm` 用預設的。其中和 frame 樹有關的：

`configure_local_root`、`is_main_frame_root`、`create_remote_frame`、`swap_local_to_remote`、`swap_remote_to_local`、`delete_remote_frame`、`update_replication_state`、`child_frame_crashed`、`post_message_event`、`set_remote_frame_loading`、`dispatch_remote_frame_load`、`set_remote_frame_surface`、`remote_frames_of_local_root`、`remote_frame_info`、`remote_frame_of_owner`、`swap_local_root_to_remote`、`set_opened_by_script`、`set_remote_page_state`、`set_frame_opener`、`frame_parent`、`child_frames`、`create_sandboxed_window`、`inherit_origin`、`take_commit_here`、`local_root_take_frames_changed`、`set_frame_name`。

預設值裡會答錯的：`is_main_frame_root` 回 `true`（在別的 process 底下的 wasm local root 也是）；`configure_local_root` 不記 parent 和複製的狀態；`swap_local_root_to_remote` 當成 `destroy_local_root`。各自造成什麼沒有逐項驗證。

`dom_wasm` 自己的樹（`crates/dom_wasm/src/engine.rs`）：`WasmPage`（focused、hidden）和 `WasmRoot`（每個 local root 一筆：token、文件、loader、導覽、`event_handler`、host 的物件），沒有子 frame、沒有遠端 frame。

### 跨 engine 的 iframe 現在走到哪裡

Browser 對主 frame 和子 frame 都算 `ScriptEngineKind`（`crates/browser/src/web_contents.rs`），renderer 的鎖不收那個 engine 時，子 frame 在另一個 renderer 當 local root。

2026-12-03 在 headless 裡量，之後寫成 `shell` 的 `wasm_documents` 的兩個測試（`cargo test -p shell --test it wasm_documents::`）：

| 頁面 | 結果 |
| --- | --- |
| JS 文件裡的 `<iframe>` 載入 wasm 文件 | wasm 的 script 有執行（guest 加的段落畫出來了） |
| wasm 文件裡的 `<iframe>` 載入 wasm 文件 | 沒有子文件，什麼都沒畫 |

只用了 `file:` 的 URL、只看畫面；輸入、focus、DevTools 經過這條路沒有驗過。

### 經過 `dom` 的樹的存取

`content_document`、`child_content_documents`、`frame_owner` 三個存取函式在 `crates/dom/src` 以外用了 107 處（`dom_api` 48、`dom` 的測試 35、`dom_js` 13、`renderer` 11），`crates/dom/src` 裡 28 處。路線圖估的約 200 處可能算了更多函式。做法 B 留著這三個函式、只改裡面，這些地方大多不用動。

## 做法 A 和 B

| | A：表搬到 `dom_api` | B：frame 是 `dom` 的 GC 物件 |
| --- | --- | --- |
| 規模（路線圖的尺規，沒有試做） | M 到 M–L | L |
| 樹記幾份 | 還是三處，兩個 engine 共用 | 一份 |
| 和 Chromium | 分層對上（樹不在 V8 那一側），結構不同 | 結構也對上（`Frame` 是 GC 物件、iframe 指向 frame） |
| 從文件找 frame | 線性掃描，或另外加索引 | 一個指標 |
| 擁有權 | 不變：engine 擁有表，表用 `NodeRoot` 抓著文件 | 換一套：heap 擁有 frame，engine 抓著 main frame |
| 讀 frame | 直接借 | 在 `Dom` 的 `read`、`mutate` 裡 |
| 風險 | 低 | host 的物件和 heap 的借用切不切得乾淨沒有驗證 |
| 之後要 B | 操作要照新的資料模型再改一次 | — |

效能：frame 的數量是個位數到幾十，兩個做法的記憶體都可以不計。差別在進 script 的路上取 context 要查幾次（「待決定」第 3 條），和從文件找 frame（現在每次線性掃描）；都沒有量過。

B 用得到的現有機制：

- heap 上的物件帶 heap 外的資料：`LocalExternal`（`Window` 的 `storage_events`、`RemoteWindow` 的 `name`）。
- heap 上的物件帶 engine 的參照：`JsEdge`（`Window` 和 `RemoteWindow` 的 `wrapper`），和節點的 `engine_word`。
- 遠端的那一半已經是 GC 物件：`RemoteWindow` 的 parent、owner、children。

## 和 Chromium、Firefox 的對照

2026-12-03 讀的是兩邊 `main` 當時的檔案（GitHub 上的 mirror，沒有記 commit）。每一項後面是檔案和看到的宣告。

### Chromium

| 這份說的 | 原始碼 | 檔案 |
| --- | --- | --- |
| `Frame` 是 GC 物件 | `class CORE_EXPORT Frame : public GarbageCollected<Frame>` | `third_party/blink/renderer/core/frame/frame.h` |
| 樹的連結是 frame 的欄位 | `Member<Frame> parent_`、`previous_sibling_`、`next_sibling_`、`first_child_`、`last_child_`；另有 `mutable FrameTree tree_node_`（`Tree()` 回它） | 同上 |
| frame 抓著 page、owner、window、client、opener | `Member<Page> page_`、`Member<FrameOwner> owner_`、`Member<DOMWindow> dom_window_`、`Member<FrameClient> client_`、`Member<Frame> opener_` | 同上 |
| frame 抓著 V8 的部分 | `const Member<WindowProxyManager> window_proxy_manager_` | 同上 |
| 還沒 commit 的 local frame 掛在它要取代的 frame 上 | `Member<LocalFrame> provisional_frame_` | 同上 |
| `LocalFrame`、`RemoteFrame` 繼承 `Frame` | `class CORE_EXPORT LocalFrame final : public Frame, …`、`class CORE_EXPORT RemoteFrame final : public Frame, …` | `core/frame/local_frame.h`、`core/frame/remote_frame.h` |
| iframe 指向 frame | `Member<Frame> content_frame_` | `core/html/html_frame_owner_element.h` |
| `contentDocument` 經過 frame | `DynamicTo<LocalFrame>(content_frame_.Get())`，是的話回 `GetDocument()`，不是回 `nullptr`；`contentWindow` 回 `content_frame_->DomWindow()` | `core/html/html_frame_owner_element.cc` |
| `Page` 是 GC 物件、持有 main frame | `class CORE_EXPORT Page final : public GarbageCollected<Page>, …`、`Member<Frame> main_frame_` | `core/page/page.h` |
| focus 和 visibility 在 page 上 | `const Member<FocusController> focus_controller_`、`SetVisibilityState`、`RelatedPages()` | 同上 |
| page 由 `WebViewImpl` 抓著 | `Persistent<Page> page_` | `core/exported/web_view_impl.h` |
| client 是另一個物件，也在 heap 上 | `class CORE_EXPORT FrameClient : public GarbageCollected<FrameClient>`、`class CORE_EXPORT LocalFrameClient : public FrameClient` | `core/frame/frame_client.h`、`core/frame/local_frame_client.h` |
| local root 的 widget 不是 frame 的一部分 | `FrameWidget* GetWidgetForLocalRoot()`（它的說明：這個 frame 的，或最近的是 local root 的祖先的） | `core/frame/local_frame.h` |
| `WindowProxyManager`、`WindowProxy` 是 GC 物件 | `class CORE_EXPORT WindowProxyManager : public GarbageCollected<WindowProxyManager>`（`const Member<WindowProxy> window_proxy_`、`isolated_worlds_`）；`class CORE_EXPORT WindowProxy : public GarbageCollected<WindowProxy>` | `bindings/core/v8/window_proxy_manager.h`、`bindings/core/v8/window_proxy.h` |
| global proxy 是被 GC 追蹤的 V8 參照 | `TraceWrapperV8Reference<v8::Object> global_proxy_`（說明：以前是 GC root，有了一起追蹤之後不用） | `bindings/core/v8/window_proxy.h` |
| 導覽時 global proxy 留著、inner global 換新的，例外是初始的空文件同源導覽時重用 | `WindowProxy` 的說明（split window model） | 同上 |
| detach 是明確的 | `Frame::Detach`：`GetFocusController().FrameDetached(this)`；移除時 `SetOpener(nullptr)`、`ClearForClose()`，互換時 `ClearForSwap()`（留著 global proxy 的 V8 物件）；`client_->Detached(type)`、`client_ = nullptr`；`DisconnectOwnerElement()`（`owner_->ClearContentFrame()`）；`page_ = nullptr` | `core/frame/frame.cc` |
| 互換是換一個 frame 物件 | `Frame::SwapImpl`：先 `Detach`，`ReleaseGlobalProxies`，和新的 frame 交換兄弟的連結、改 parent 的 `first_child_`、`last_child_`，opener 搬過去，`owner->SetContentFrame(*new_local_frame)`（main frame 是 `SetMainFrame`），最後 `new_frame->GetWindowProxyManager()->SetGlobalProxies(global_proxies)` | 同上 |
| `SiteInfo` 有 site 以外的維度 | `is_sandboxed_`、`is_guest_`、`is_jit_disabled_`、`are_v8_optimizations_disabled_`、`is_fenced_`、`web_exposed_isolation_info_`、`embedder_isolation_info_`（`is_pdf()` 讀的是它） | `content/browser/site_info.h` |
| 內建的 PDF viewer 是 embedder 定的隔離 | `EmbedderIsolationInfo` 的說明：`kPdf` 照 site 分組、同網站的幾個 PDF 可以共用 process、JIT 關掉 | `content/browser/embedder_isolation_info.h` |
| 加的維度不能分開能互相 script 的文件 | `SiteInfo` 的說明：同一個 `BrowsingInstance` 裡能互相 script 的兩份文件一定是同一個 `SiteInfo`、同一個 process；「any extra members of SiteInfo do not cause two documents that can script each other to end up in different SiteInfos」 | `content/browser/site_info.h` |

和草稿原本寫的不一樣、改掉的三處：

- **`is_pdf` 不是 `SiteInfo` 的欄位**：現在是 `embedder_isolation_info_` 的一種模式。`SiteInfo` 和 `ProcessLock` 都沒有寫「只差這一維的兩個鎖要不同的 process」，`kPdf` 的說明也沒有說為什麼分開；能確定的只有它是 `SiteInfo` 比較的一部分。原本拿它當 engine 那一維的先例，改成說明 machopo 在這裡違反 `SiteInfo` 的原則。
- **互換時交接的是 global proxy，不是 `WindowProxy`**：`WindowProxy` 物件各自留在自己的 frame 的 `WindowProxyManager`，交過去的是它抓著的 V8 的 global proxy。
- **Blink 的 client 在 heap 上**：原本寫「host 的物件留在 heap 外面」和 Blink 是同一個切法，只對一半（是不同的物件），`FrameClient` 本身是 GC 物件。

沒讀到的：`local_frame.h` 後面約五分之一（`LocalFrame` 有沒有自己的 client 欄位沒有確認，`Frame::client_` 確認了）；`WindowProxy` 的說明第 80 行以後；`ProcessLock` 怎麼比較那幾維的實作（`.cc`）。

### Firefox

| 這份說的 | 原始碼 | 檔案 |
| --- | --- | --- |
| 樹是 `BrowsingContext` | 說明：「the cross process replicated environment in which information about documents is stored. In particular the tree structure of nested browsing contexts is represented by the tree of BrowsingContexts」 | `docshell/base/BrowsingContext.h` |
| 它是 cycle collection 管的 | `NS_DECL_CYCLE_COLLECTING_ISUPPORTS`、`NS_DECL_CYCLE_COLLECTION_SKIPPABLE_SCRIPT_HOLDER_CLASS(BrowsingContext)` | 同上 |
| 記著 embedder 的元素、parent、children | `RefPtr<Element> mEmbedderElement`、`RefPtr<WindowContext> mParentWindow`（parent 經過 `WindowContext`）、`Children()`、`GetParent()`、`Top()` | 同上 |
| frame 的元素抓著 `nsFrameLoader` | `class nsFrameLoaderOwner : public nsISupports`、`RefPtr<nsFrameLoader> mFrameLoader`、`GetBrowsingContext()` | `dom/base/nsFrameLoaderOwner.h` |
| 從 `nsFrameLoader` 拿到 `BrowsingContext` | `GetBrowsingContext()`、`GetExtantBrowsingContext()`、`RefPtr<mozilla::dom::BrowsingContext> mPendingBrowsingContext`；owner 是 `mOwnerContent`（弱的） | `dom/base/nsFrameLoader.h` |

沒讀到的：`nsFrameLoader` 的 `.cpp`（`GetBrowsingContext` 怎麼拿）。

## 原型要回答的

一題：frame 是 `dom` 的 GC 物件、`LoadSink` 和 `FrameClient` 這些 host 的物件留在 heap 外面時，`create_child` 和 `swap_local_to_remote` 借用寫不寫得順。

- 為什麼是這兩個：`create_child` 一路上交錯讀 `Dom`、呼叫 `FrameClient`（它要借 `Dom`）、通知 layout、建 realm；`swap_local_to_remote` 同時動 local 的 frame、遠端的 frame、iframe 和 global proxy。這兩個寫得順，其他的操作是它們的子集。
- 範圍：只改這兩條路，`dom_js` 其他地方照舊用舊的表；不求測試全過，不合併。
- 順便記下：這兩個操作裡 V8 專屬的行數（修正上面「大約三成」的估計），和 README「待決定」第 2、3 條在原型裡用了哪一種、順不順。
- 退回做法 A 的條件：要靠 `RefCell`，或把 host 的物件先拿出來、呼叫完再放回去才寫得過，而且不只一兩處。
