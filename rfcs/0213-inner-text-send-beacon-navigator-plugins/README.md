# RFC 0213：`HTMLElement.innerText`／`outerText`、`navigator.sendBeacon()` 與 HTML §8.9.1.5 `navigator.plugins`／`mimeTypes`／`pdfViewerEnabled`

- 開始日期：2026-12-14
- 狀態：✅ 已完成：2026-12-14
- 細節：無（進度、驗收與突變測試結果見 [progress.md](progress.md)）

## 摘要

以純 safe Rust、零新外部 crate、零新增 IPC 訊息變體與 `legacy_unbounded`、`dom_wasm` WIT 零擴張，補齊三塊全網高使用率的標準 Web 平台能力：（1）HTML §8.9.1.5 `NavigatorPlugins` 完整成員——`navigator.pdfViewerEnabled`（回傳 `true`）、`navigator.plugins`（`PluginArray` 含 5 筆標準 PDF viewer `Plugin`）、`navigator.mimeTypes`（`MimeTypeArray` 含 2 筆標準 PDF `MimeType`）與 `navigator.javaEnabled()`（固定 `false`）；（2）W3C Beacon API `navigator.sendBeacon(url, data?)`，複用既有 `FetchHostRequest::Start`（`keepalive: true`）與 Browser `outlives_client` 保活機制，並於 `dom::ExecutionContext` 實作與 `fetch(..., { keepalive: true })` 共用的 64 KiB（`65_536` bytes）keepalive 配額；（3）HTML §3.2.6.1 `HTMLElement.innerText` 與 `HTMLElement.outerText`，getter 於 `crates/layout` 複用既有 `BoxTree`／`InlineContent`／`BoxFragment` 收集已摺疊且已套用 `text-transform` 的渲染文字，setter 實作 `[CEReactions]` `[LegacyNullToEmptyString]` 換行轉 `<br>` 與 `outerText` 鄰接文字節點合併。

## 動機

現況（2026-12-14，`main`）：

- `docs/limitations.md` 的「Bindings 和 DOM API」明確記載 `navigator` 沒有 `plugins`、`mimeTypes`、`javaEnabled()`、`pdfViewerEnabled`，大量現代網站與相容性偵測會將 `plugins` 缺席視為精簡 webview 或非桌面環境。
- 現代 SPA 與分析／事件上報流程廣泛呼叫 `navigator.sendBeacon(url, data)`，特別是在頁面卸載或關閉 iframe 時送出不阻塞主流程的 `POST` 請求；machopo 已有 `keepalive` fetch 底座與 Browser `outlives_client`，但尚未暴露 `sendBeacon()`，也尚未對 `keepalive` 請求套用 Fetch §4.5 的 64 KiB 累計上限。
- `HTMLElement` 尚未提供 `innerText` 與 `outerText`，造成依賴渲染後文字讀寫（考慮 `display: none`、`visibility: hidden`、`white-space` 摺疊、`text-transform`、`<br>`、`<p>`、表格換欄換列）的網站只能退回 `textContent` 或直接失敗。
- 三項能力皆為正統 W3C／WHATWG 標準，各有完整上游 WPT 套件，且與進行中的 [RFC 0211](../0211-request-results-and-budgets/README.md) 互不衝突。

### 目標

1. 於 `crates/dom`、`crates/dom_api`、`crates/dom_js` 實作僅對 `Window` JS 暴露的 HTML §8.9.1.5 `NavigatorPlugins`：`navigator.pdfViewerEnabled`（`true`）、`navigator.plugins`（`PluginArray`，5 筆標準 PDF viewer `Plugin`）、`navigator.mimeTypes`（`MimeTypeArray`，2 筆標準 PDF `MimeType`）與 `navigator.javaEnabled()`（`false`），完整支援 `[SameObject]`、`[LegacyUnenumerableNamedProperties]`、indexed 與 named 查詢、`item()`、`namedItem()`、`refresh()` 與 `enabledPlugin`。
2. 於 `crates/dom`、`crates/dom_api`、`crates/dom_js`、`crates/renderer` 實作僅對 `Window` JS 暴露的 `navigator.sendBeacon(url, data?)`，複用既有 `FetchHostRequest::Start`（`keepalive: true`）與 `dom_api::body::extract_body`，並在 `dom::ExecutionContext` 實作 `sendBeacon()` 與 `fetch(..., { keepalive: true })` 共用的 64 KiB（`65_536` bytes）in-flight 配額記帳與回應扣回。
3. 於 `crates/layout`、`crates/renderer`、`crates/dom_api` 實作僅對 JS 暴露的 `HTMLElement.innerText` 與 `HTMLElement.outerText`：getter 透過 `FrameLayout::rendered_text` 直接讀取 `layout` 已算好的 `BoxTree`／`InlineContent`／`BoxFragment`（未連線或未渲染時回退 `textContent`），setter 照 HTML §3.2.6.1 實作 `[CEReactions]` `[LegacyNullToEmptyString]` rendered text fragment 替換與 `outerText` 鄰接 `Text` 合併。

### 不在範圍內

- 實作真正的內建 PDF 渲染檢視器（仍記於 `docs/limitations.md`）。
- 改寫 `Selection.toString()`（Chromium 中 `Selection.toString()` 走獨立的 Range-based `TextIterator`，與元素層級的 `ElementInnerTextCollector` 分開維護；留待後續）。
- 擴充 `crates/dom_wasm/wit/machopo-dom.wit`（本 RFC 所有新增介面與成員皆僅對 JS 暴露）。
- Browser 側跨多個獨立 `ExecutionContext` 共享的 64 KiB keepalive 配額或全域佇列上限（留由 [RFC 0211](../0211-request-results-and-budgets/README.md) 與後續邊界預算機制統一控管）。
- CSP `connect-src` 攔截 `sendBeacon()`（machopo 尚未實作 `connect-src`）。

### 已解決的 `docs/limitations.md` 條目

- 「Bindings 和 DOM API」的 `navigator`：移除「沒有 `plugins`、`mimeTypes`、`javaEnabled()`、`pdfViewerEnabled`」，改註記已照 HTML §8.9.1.5 暴露標準 PDF viewer 清單（`pdfViewerEnabled = true`、5 筆 `Plugin` 與 2 筆 `MimeType`、`javaEnabled() = false`；尚無內建 PDF 檢視器）以及 `sendBeacon()`（與 `fetch(keepalive)` 共用每 `ExecutionContext` 64 KiB 配額）。
- 「Bindings 和 DOM API」的 Navigation Timing 與 `fetch()` keepalive：更新卸載保活與 per-`ExecutionContext` 64 KiB 上限說明。
- 「Bindings 和 DOM API」的 `HTMLElement`：移除「沒有 `innerText`、`outerText`」，改註記僅對 JS 暴露與剩餘正交邊角限制（`::first-line`／`::first-letter`、未展開 `<details>` 折疊內容、語系特定 `text-transform`）。
- 「WebDriver 和自動化」與 `crates/driver/README.md`：更新 `link text`／`partial link text` 說明（`innerText` 已具備，僅 WebDriver 定位器尚未接線）。

## 設計概要

對網頁作者而言：

- `navigator.pdfViewerEnabled` 回傳 `true`，`navigator.plugins` 列出 5 筆標準 PDF viewer `Plugin` 並支援 `plugins[0]`、`plugins["PDF Viewer"]`、`plugins.item(i)`、`plugins.namedItem(name)` 與 `plugins.refresh()`；`navigator.mimeTypes` 列出 `"application/pdf"` 與 `"text/pdf"`（`enabledPlugin === navigator.plugins[0]`）；`navigator.javaEnabled()` 回傳 `false`。
- `navigator.sendBeacon(url, data?)` 以非阻塞 `POST`（`keepalive: true`、`credentials: "include"`、`redirect: "follow"`）送出字串、`ArrayBuffer`/`ArrayBufferView`、`Blob`、`FormData` 或 `URLSearchParams`；在單一 `ExecutionContext` 累計進行中 keepalive 負載超過 64 KiB 時同步回傳 `false`（0 bytes 例外照送），傳入 `ReadableStream` 或非 `http:`/`https:` URL 時拋出 `TypeError`，在 `iframe.remove()` 或頁面卸載前呼叫仍會在背景完成送出。
- `element.innerText` 與 `element.outerText` 讀取時反映 CSS 排版後的可見文字（含 `white-space` 摺疊、`text-transform`、`display: none`／`contents`、`visibility: hidden`／`collapse`、`<br>`、`<p>` 段落空行與表格 `\t`/`\n` 分隔；未連線或未渲染時回退 `textContent`）；寫入時將 `\r\n`／`\r`／`\n` 轉為 `<br>` 並替換內容（`outerText` 替換自身並合併前後相鄰 `Text` 節點，無父節點時拋出 `NoModificationAllowedError`）。

對改 machopo 的人而言：

- `PluginArray`、`MimeTypeArray`、`Plugin`、`MimeType` 為輕量 `GcObject`（惰性建立、`[SameObject]` 掛於 `Navigator`，全讀 `&'static str`，零字串配置），沿用既有 `crates/dom_js/src/named.rs` 的 `[LegacyUnenumerableNamedProperties]` 與 `#[indexed]` 機制。
- `sendBeacon()` 直接重用 `dom_api::body::extract_body`、`protocol::network::is_cors_safelisted_request_header` 與 `FetchHostRequest::Start`（零新 IPC 訊息），並在 `dom::ExecutionContext` 統一管理 `inflight_keepalive_bytes`。
- `innerText`／`outerText` 的渲染文字收集位於 `crates/layout` 的 `inner_text` 模組，透過 `FrameLayout::rendered_text` 暴露給 `crates/dom_api`，直接讀取 `InlineLayout::text`、`sources`、`styles`、`controls`、`BoxTree` 與 `BoxFragment`，維持 CSS Text 3 摺疊與轉換單一真相來源。

## 詳細設計

### 1. HTML §8.9.1.5 `NavigatorPlugins`（`crates/dom`、`crates/dom_api`、`crates/dom_js`）

- 於 `crates/dom/src/navigator.rs` 新增四個輕量 `GcObject`（掛在 `Navigator` 的惰性 `Option<Member<...>>` 欄位上，未存取時零配置）：
  - `PluginArray`：持有 `navigator: Member<Navigator>` 與固定 5 槽惰性快取 `[Option<Member<Plugin>>; 5]`（確保每次 `plugins[i]`、`plugins.item(i)`、`plugins.namedItem(name)` 與 `mimeType.enabledPlugin` 傳回同一 `Plugin` 實例）。
  - `MimeTypeArray`：持有 `navigator: Member<Navigator>` 與固定 2 槽惰性快取 `[Option<Member<MimeType>>; 2]`。
  - `Plugin`：持有 `navigator: Member<Navigator>` 與 `index: u8`（`0..5`），透過 `Navigator` 的 `MimeTypeArray` 共用 2 筆 `MimeType` 實例（依 HTML §8.9.1.5 與 WPT `plugins-and-mimetypes.html`，`navigator.mimeTypes[j].enabledPlugin === navigator.plugins[0]`，`plugin.item(j) === navigator.mimeTypes[j]`）。
  - `MimeType`：持有 `plugin: Member<Plugin>` 與 `index: u8`（`0..2`）。
- 靜態常數表（HTML §8.9.1.5）：
  - 5 個 plugin 名稱：`"PDF Viewer"`、`"Chrome PDF Viewer"`、`"Chromium PDF Viewer"`、`"Microsoft Edge PDF Viewer"`、`"WebKit built-in PDF"`；`description = "Portable Document Format"`、`filename = "internal-pdf-viewer"`。
  - 2 個 MIME type：`"application/pdf"`、`"text/pdf"`；`description = "Portable Document Format"`、`suffixes = "pdf"`。
- WebIDL（`crates/dom_api/src/interfaces.rs`，僅對 `Window` JS 暴露、不進 WIT）：
  - `Navigator` 新增 `[SameObject] readonly attribute PluginArray plugins`、`[SameObject] readonly attribute MimeTypeArray mimeTypes`、`readonly attribute boolean pdfViewerEnabled`（回傳 `true`）與 `boolean javaEnabled()`（回傳 `false`）。
  - `PluginArray`（`[LegacyUnenumerableNamedProperties]`）：`length`、`refresh()`（no-op）、`item(unsigned long index) -> Option<Plugin>`、`namedItem(DOMString name) -> Option<Plugin>`、`#[indexed(getter)]`、`#[named(getter)]`、`#[iterable]`。
  - `MimeTypeArray`（`[LegacyUnenumerableNamedProperties]`）：`length`、`item(unsigned long index) -> Option<MimeType>`、`namedItem(DOMString name) -> Option<MimeType>`、`#[indexed(getter)]`、`#[named(getter)]`、`#[iterable]`。
  - `Plugin`（`[LegacyUnenumerableNamedProperties]`）：`name`、`description`、`filename`、`length`、`item(unsigned long index) -> Option<MimeType>`、`namedItem(DOMString name) -> Option<MimeType>`、`#[indexed(getter)]`、`#[named(getter)]`、`#[iterable]`。
  - `MimeType`：`type`、`description`、`suffixes`、`enabledPlugin`。
- 核對 `crates/dom_js/src/named.rs` 的 `[LegacyUnenumerableNamedProperties]` 行為（`Object.keys`／`for..in` 不列舉具名屬性，僅列索引屬性，但 `plugins["PDF Viewer"]` 與 `in` 可查詢）。

### 2. W3C `navigator.sendBeacon()` 與共用 64 KiB Keepalive 配額（`crates/dom`、`crates/dom_api`、`crates/dom_js`、`crates/renderer`）

- **共用 64 KiB Keepalive 配額（`crates/dom/src/fetch.rs`）**：
  - 常數 `MAX_KEEPALIVE_BYTES: usize = 65_536`（64 KiB）。
  - `ExecutionContext` 維護 `KeepaliveBudget`（`total_bytes: usize` 與 `inflight: HashMap<u64, usize>` 依請求編號記錄已扣額度，整數算術使用 `checked_add`／`saturating_add`／`saturating_sub`，避免重複扣減或溢位）。
  - `sendBeacon()` 與 `fetch(..., { keepalive: true })` 啟動前皆檢查：若 `total_bytes + len > MAX_KEEPALIVE_BYTES`：
    - `sendBeacon()` 同步回傳 `false`（不發請求、不扣額度）；
    - `fetch(..., { keepalive: true })` 回傳 rejected `TypeError` Promise（符合 Fetch §4.5）。
  - 當 `len == 0` 時，即使 `total_bytes == MAX_KEEPALIVE_BYTES`，`total_bytes + 0 <= MAX_KEEPALIVE_BYTES` 仍放行（對應 `beacon-basic.https.window.js`）。
  - 請求完成、失敗或中止時（含串流 `fetch()` 直到 `ResourceComplete`／取消／錯誤／`AbortSignal` 結束，與非串流 `sendBeacon()` 於 `ResourceLoaded`），依請求編號從 `inflight` 移除並扣回 `total_bytes`。
- **`navigator.sendBeacon(url, data?)` 演算法（`crates/dom_api/src/fetch.rs`）**：
  - 僅暴露於 `Window` 的 `Navigator`（不暴露於 `WorkerNavigator`、不進 WIT），參數 `(url: USVString, data?: BodyInit? = null) -> bool`。
  - 步驟依 W3C Beacon §3.1：
    1. 取得 `this` 所屬 `Window` 的 `Document` 與 relevant settings object 的 API base URL；以 UTF-8 解析 `url`（失敗丟 `TypeError`，符合 WPT `beacon-url-encoding-euc-kr.https.html`）。
    2. 檢查解析後 URL scheme 必為 `"http"` 或 `"https"`（否則丟 `TypeError`）；若文件已 `is_discarded`，依規範回傳 `false`。
    3. 若 `data` 非 `null`/`undefined`：呼叫 `dom_api::body::extract_body` 取出 `ExtractedBody`；若為 `ExtractedBody::Stream`（`ReadableStream`）立刻丟 `TypeError`；否則取得 `BodyData` 與 `content_type: Option<String>`，以 `BodyData::total_len()` 取得精確 byte 長度（含遠端 `Blob` 亦為 O(1) 零同步讀取）。
    4. 計算 `transmitted_bytes` 並向 `ExecutionContext` 檢查與預扣 64 KiB keepalive 配額；超限立即回傳 `false`。
    5. 決定 `RequestMode`：若 `content_type` 為 `None` 或 `protocol::network::is_cors_safelisted_request_header("content-type", ct)` 為真則設為 `RequestMode::NoCors`，否則設為 `RequestMode::Cors`。
    6. 建構 `FetchRequest`：`method = "POST"`、`keepalive = true`、`credentials = RequestCredentials::Include`、`redirect = RequestRedirect::Follow`、`cache = RequestCache::Default`、`referrer = document_referrer_url(...)`、`referrer_policy` 取文件當下快照、`headers` 在有 `content_type` 時附掛 `("Content-Type", ct)`、`is_xhr = false`、`is_beacon = true`（不建 Promise 且完成時丟棄回應 body 只釋放配額）。
    7. 操作尾端經既有的 `Microtasks::FETCHES` 沖刷機制在 `sendBeacon()` 返回 JS 前透過 `LoadSink` 送入 Browser 的 `IoThreadHost`，使緊接著執行的 `iframe.remove()` 或頁面導覽離開不會取消該 keepalive 請求。
    8. 回傳 `true`。
- **Renderer／Browser 串接（`crates/renderer/src/loader.rs`、`crates/renderer/src/render_thread/network_agent.rs`）**：
  - `is_beacon` 請求複用既有 `RendererHostMsg::FetchResource`（`stream_response: false`、`keepalive: true`、`destination: RequestDestination::Empty`），DevTools `NetworkAgent` 標記資源類型為 `"Ping"`，回應回來時通知 `dom_api` 釋放該 `request_id` 的 keepalive 配額並丟棄回應內容；若文件已卸載，`CancelResource { client_gone: true }` 保留 Browser 端 `outlives_client` 繼續完成請求（含 redirect 與 CORS preflight）。

### 3. HTML §3.2.6.1 `HTMLElement.innerText` 與 `outerText`（`crates/layout`、`crates/renderer`、`crates/dom_api`）

- **`crates/layout` 的 `inner_text` 模組（`crates/layout/src/inner_text.rs`）**：
  - 新增 `BoxTree::rendered_text<'gc>(&self, cx: &Cx<'_, 'gc>, token: &LocalToken, element: NodeRef<'gc>) -> Option<String>`，並透過 `FrameLayout::rendered_text<'gc>(&self, cx: &Cx<'_, 'gc>, element: NodeRef<'gc>) -> Option<String>` 暴露給 `dom_api`（`crates/renderer/src/frame_view.rs` 委派至 `BoxTree`）。
  - `InlineContent`（`crates/layout/src/inline/content.rs`）將 `run_starts` 升級為 `run_ranges: Vec<Range<usize>>` 並新增 `rendered_text_for_node(node, out)`，直接切取該 text node 的已摺疊與套用 `text-transform` 區段（跳過 `controls` bidi 控制字元、pseudo-element runs 與 `visibility != Visible`，且不讓原子內聯 `\u{FFFC}` 滲入文字）。
  - `SvgSource`／`SourceText`（`crates/layout/src/svg.rs`、`crates/layout/src/svg_text.rs`）於擷取階段保留 `visibility == Visible` 的文字供 `SvgSource::collect_rendered_text` 收集（略過 `<defs>`、`SourceKind::Hidden` 與 `<stop>` 等非繪製元素）。
  - **是否被渲染判定（HTML §3.2.6.1 step 1）**：檢查 `is_connected`、計算樣式、`display: none`（含 `contents_is_none`）、祖先是否含 non-traversing replaced HTML 元素或 `<svg>`，以及未分配到 `<slot>` 的 shadow host 子節點（`<select>` 的 `<option>`／`<optgroup>` 例外）；未渲染時回傳 `None`，由 `dom_api` 回退 `textContent`。
  - **渲染文字收集（HTML §3.2.6.1 "rendered text collection steps"）**：
    - 沿 DOM 樹序走訪子孫，輸出 `Vec<Item>`（`Text(String)` 或 `RequiredLineBreak(u8)`）：
      - **Text node**：查 `BoxTree::texts` 所屬的 `InlineContent`，呼叫 `rendered_text_for_node`。
      - **`<br>`**：略過子節點，若 `visibility == Visible` 輸出 `Item::Text("\n")`。
      - **Non-traversing replaced HTML 元素**：`<img>`、`<iframe>`、`<canvas>`、`<input>`、`<textarea>`、`<audio>`、`<video>`、`<embed>`、`<object>` 不遍歷 light-DOM 子節點（不改動 `tree_builder::is_replaced`）。
      - **`<select>`／`<optgroup>`／`<option>`**：依 HTML §3.2.6.1 僅收集後代 `<option>` 與 `<optgroup>`（略過巢狀 `<optgroup>` 與直接掛於 `<select>` 下的裸文字）；對未進 `BoxTree` 的菜單式 `<select size="1">` `<option>` 呼叫 `inline::collect::collapsed_visible_text`（與正常排版共用 CSS Text 3 phase-I 摺疊與 `text-transform`）。
      - **CSS `table-cell` 與 `table-row`**：非最後一個可見 cell 附加 `"\t"`，非最後一個可見 row（依 DOM 順序而非視覺 `thead`/`tfoot` 重排）附加 `"\n"`；`visibility != Visible` 僅透傳子項而不加分隔或換行。
      - **`<p>` 與 block-level 容器**：`<p>` 前後各加 `RequiredLineBreak(2)`，其餘 block-level 容器前後各加 `RequiredLineBreak(1)`。
    - **收尾正規化（`finalize_items`）**：移除空字串與開頭／結尾的 `RequiredLineBreak`，將相鄰多個 `RequiredLineBreak` 合併為 `max(count)` 個 `'\n'` 後串接。
- **Getter 與 Setter（`crates/dom_api/src/inner_text.rs` 與 `interfaces.rs`）**：
  - `HTMLElement` 新增 `#[ce_reactions] attribute innerText: LegacyNullToEmptyString` 與 `outerText`（僅對 JS 暴露、不進 WIT；`Element`/`SVGElement`/MathML 不暴露）。
  - **Getter**：呼叫 `cx.with_layout(this, |layout| layout.rendered_text(cx, this))`（內部已守住 `is_connected` 並更新該 frame 的 style 與 layout）；回傳 `None` 時直接回退 `cx.text_content(this)`。
  - **`rendered_text_fragment(cx, document, value)`**：掃描 `value`，遇 `\r\n`、`\r`、`\n` 先附掛非空 `Text` 再附掛 HTML `<br>`，尾端非空文字附掛 `Text`（空字串回傳空 fragment）。
  - **`innerText` setter**：以 `cx.replace_all(this, Some(fragment))` 替換全部子節點（`[CEReactions]`）。
  - **`outerText` setter**：無 parent 時拋 `NoModificationAllowedError` `DOMException`；若 fragment 為空先插一個空 `Text("")`；呼叫 `cx.replace_child(parent, fragment, this)` 後，僅針對 `next` 與 `previous` 兩個替換邊界呼叫 `cx.replace_data`＋`cx.remove` 合併相鄰 `Text` 節點（觸發 `MutationObserver` `characterData` 紀錄並維持 live `Range`，不對父節點做全樹 `normalize()`）。

### 測試

完整驗收結果、WPT 紀錄與三階段突變測試結果見 [progress.md](progress.md)。

### 分階段

1. **第 1 階段：HTML §8.9.1.5 `navigator.plugins`／`mimeTypes`／`pdfViewerEnabled`／`javaEnabled()`**（含 `dom`/`dom_api`/`dom_js`、WPT `plugins-and-mimetypes.html` 與第 1 階段 mutation test）。
2. **第 2 階段：W3C `navigator.sendBeacon()` 與共用 64 KiB keepalive 配額**（含 `dom`/`dom_api`/`dom_js`/`renderer`、WPT `beacon/` 與第 2 階段 mutation test）。
3. **第 3 階段：HTML §3.2.6.1 `HTMLElement.innerText`／`outerText` 與收尾**（含 `layout`/`renderer`/`dom_api`/`dom_js`、WPT `the-innertext-and-outertext-properties/`、`about:demo` 與情境、第 3 階段 mutation test、全 workspace 驗證與文件更新）。

## 缺點

- `navigator.pdfViewerEnabled` 回傳 `true` 與 5 筆標準 PDF viewer 條目，但 machopo 尚無真正的內建 PDF 渲染器，會在 `docs/limitations.md` 明註。
- 新增 4 個輕量 `GcObject` 型別（`PluginArray`、`MimeTypeArray`、`Plugin`、`MimeType`），皆採惰性建立（未存取不配置），但需於 merge 後執行 CI GC 驗證。
- `sendBeacon()` 的 64 KiB keepalive 配額為 per-`ExecutionContext` 記帳，跨 frame 全域上限留待後續 Browser 端預算體系補齊。
- `Selection.toString()` 暫不改寫（仍維持 Range 文字），留待後續另補 Range-based `TextIterator`。

## 理由和其他做法

- **為什麼選 1A（含 `javaEnabled()` 且 `dom_wasm` WIT 零擴張）而非 1B／1C**：`javaEnabled()` 同屬 HTML §8.9.1.5 `NavigatorPlugins` mixin 且僅一行常數，一併補齊可讓 WPT `Navigator` 介面形狀完整；維持 WIT 凍結避免無消費者之 ABI 擴張。
- **為什麼選 2A（`pdfViewerEnabled = true`＋5 筆標準 PDF 條目）而非 2B（`false`＋空陣列）**：桌面版 Chrome／Firefox／Safari 均預設回傳這份 5 筆清單，與 machopo 既有的桌面 Chrome UA 一致，且能讓 WPT 實際覆蓋 `Plugin`／`MimeType` 完整行為。
- **為什麼選 3A（複用 `layout` `InlineContent`/`BoxTree` 且不動 `Selection.toString()`）而非 3B／3C**：避免重寫 CSS Text 3 空白摺疊與 `text-transform` 造成與實際排版分歧；且對齊 Chromium 將元素級 `ElementInnerTextCollector` 與 Range 級 `TextIterator` 分開維護。
- **為什麼選 4A（複用 `FetchResource`＋共用 per-`ExecutionContext` 64 KiB 配額）而非 4B／4C**：零新增 IPC 線材且與 Fetch §4.5 共用 keepalive 配額規範一致；同步 `boolean` 回傳值本來就必須在 renderer 端當場判定配額。
- **為什麼選 5A（三階段一功能一階段）而非 5B／5C**：三個領域完全正交，由小到大切分讓每階段 diff、WPT 與 mutation test 都乾淨聚焦。

## 先例

- **Chromium／Blink**：
  - `third_party/blink/renderer/modules/plugins/navigator_plugins.{idl,cc}` 與 `dom_plugin_array.cc`（桌面版 `pdfViewerEnabled = true`、5 筆標準 PDF viewer `DOMPlugin` 與 2 筆 `DOMMimeType`）；
  - `third_party/blink/renderer/modules/beacon/navigator_beacon.cc`、`PingLoader::SendBeacon` 與 `ResourceFetcher::kDefaultKeepaliveBytesLimit = 65536`（與 `fetch(keepalive)` 共用 64 KiB 預算）；
  - `third_party/blink/renderer/core/editing/element_inner_text.cc`（`ElementInnerTextCollector` 讀取 `LayoutObject`／`NGOffsetMapping`，與 `Selection::toString()` 的 `TextIterator` 分離）。
- **Firefox／WebKit**：三者皆實作相同的 HTML §8.9.1.5 5 筆 PDF viewer 清單、W3C Beacon 64 KiB keepalive 上限與 HTML §3.2.6.1 `innerText`／`outerText`。

## 已決定的事項

以下 5 項設計決定於 2026-12-14 逐條確認：

1. **整體範圍與暴露面（`1A`）**：實作 `HTMLElement.innerText`／`outerText`、`navigator.sendBeacon()`、HTML §8.9.1.5 完整 `NavigatorPlugins`（`plugins`、`mimeTypes`、`pdfViewerEnabled`、`PluginArray`、`MimeTypeArray`、`Plugin`、`MimeType` 與 `javaEnabled()`）；全部僅對 JS 暴露，`dom_wasm` WIT 維持凍結零擴張（不選 1B／1C）。
2. **`navigator.pdfViewerEnabled` 與清單策略（`2A`）**：回傳 `pdfViewerEnabled = true` 與 HTML §8.9.1.5 強制硬編碼之 5 筆 PDF viewer `Plugin` 與 2 筆 `MimeType`（惰性建立、`[SameObject]` 快取、零字串配置），於 `docs/limitations.md` 註明尚無內建 PDF 檢視器（不選 2B）。
3. **`innerText`／`outerText` 渲染文字收集架構（`3A`）**：於 `crates/layout` 新增 `inner_text` 模組並經 `FrameLayout::rendered_text` 直接讀取 `BoxTree`／`InlineContent`／`BoxFragment`（未連線或未渲染回退 `textContent`），本 RFC 不改動 `Selection.toString()`（對齊 Blink 將元素收集器與 Range `TextIterator` 分離；不選 3B／3C）。
4. **`sendBeacon()` 網路管線與 64 KiB 配額（`4A`）**：複用既有 `FetchHostRequest::Start`／`RendererHostMsg::FetchResource`（`keepalive: true`、零新 IPC 訊息），於 `dom::ExecutionContext` 實作 `sendBeacon()` 與 `fetch(..., { keepalive: true })` 共用的 64 KiB（`65_536` bytes）in-flight 配額記帳與回應扣回，並在呼叫返回前立即沖刷送出以確保緊接 `iframe.remove()` 或卸載時由 Browser 保活送完（不選 4B／4C）。
5. **分階段切分（`5A`）**：分三階段——第 1 階段 `NavigatorPlugins`、第 2 階段 `sendBeacon()`＋64 KiB 配額、第 3 階段 `innerText`／`outerText`＋`about:demo`／情境與文件收尾；每階段獨立驗證與 mutation test 並停下審核（不選 5B／5C）。

第 2 階段細部實作決定（2026-12-14 逐條確認）：

6. **WPT `header-content-type-and-body.html` 與 Resource Timing（`2-1A`）**：維持「沒有 Resource Timing」為獨立議題，本階段不為單一 WPT 撰寫半套只報 `beacon` 的 `PerformanceResourceTiming`；`beacon/` 其餘測試全部納管，`header-content-type-and-body.html` 暫不納管（待未來 Resource Timing RFC 一併補齊），同時在 `crates/dom_js` 與 `crates/shell` 整合測試直接覆蓋 6 種 `BodyInit` 的 `Content-Type` 與 body 傳送（不選 2-1B）。
7. **Keepalive 64 KiB 配額釋放時機（`2-2A`）**：嚴格對齊 Fetch §4.5 `done` 旗標（process response end-of-body）與 Chromium `ResourceFetcher::DidFinishLoading`，在 `ExecutionContext` 以 `fetch_id -> usize` 記帳，直到整筆載入真正結束（串流 `fetch()` 於 `ResourceComplete`／取消／錯誤／`AbortSignal` 中止，非串流 `sendBeacon()` 於 `ResourceLoaded` 完成或失敗）才扣回額度，讓 `fetch/api/request/request-keepalive-quota.html` 全數轉綠並移除 `.ini`（不選 2-2B）。
8. **`sendBeacon()` 回應傳輸模式與 DevTools 類型（`2-3A`）**：在內部 `dom::FetchRequest`／`dom::SentFetch` 新增 `is_beacon: bool`（零新 IPC 訊息），`renderer` 設 `stream_response = false` 走非串流單一 `ResourceLoaded` 釋放配額並丟棄回應，DevTools `NetworkAgent` 標記資源類型為 `"Ping"`，並維持透過 `sent_fetches` 納入 `requests_in_flight`（不選 2-3B）。

第 3 階段細部實作決定（2026-12-14 確認）：

9. **未實作 replaced 媒體元素與菜單式 `<select>` `<option>` 的處理層級（`3-2A`）**：不動 `crates/layout/src/tree_builder.rs` 的 `is_replaced` 與既有排版（零 layout／reftest 回歸風險），於 `crates/layout/src/inner_text.rs` 中將 `<audio>`／`<video>`／`<object>`／`<embed>` 視為不遍歷 light-DOM 子節點的 replaced 元素，並對未進 `BoxTree` 的菜單式 `<select size="1">` `<option>` 直接呼叫同 crate 既有的 `inline::collect::collapse_white_space`（同一套 CSS Text 3 phase-I 摺疊與 `text-transform`；不選 3-2B）；另延續 `2-1A` 原則，WPT 中依賴正交未實作功能（`::first-line`／`::first-letter`、`<details>` 折疊、`<svg><foreignObject>`、`lang="tr"` 語系大小寫）的子測試僅記最小 `.ini`，而 `outerText` 寫入對 `parent == None` 拋 `NoModificationAllowedError`、其餘交由 `replace_child` 照 HTML §3.2.6.1 檢查。

## 待決定

無（核心設計已全數確認；各階段實作細節若有跨模組取捨再於該階段開始前確認）。

## 之後的可能

- 以同一套 `layout` `InlineContent`／`TextSource` 底座另行實作 Range-based `TextIterator`，使 `Selection.toString()` 改為輸出排版後文字。
- Browser 側跨 `ExecutionContext` 的全域 keepalive 配額與 [RFC 0211](../0211-request-results-and-budgets/README.md) 預算表整合。
- 內建 PDF 檢視器。
