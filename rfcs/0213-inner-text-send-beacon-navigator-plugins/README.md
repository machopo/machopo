# RFC 0213：`HTMLElement.innerText`／`outerText`、`navigator.sendBeacon()` 與 HTML §8.9.1.5 `navigator.plugins`／`mimeTypes`／`pdfViewerEnabled`

- 開始日期：2026-12-14
- 狀態：👍 已接受：2026-12-14
- 細節：無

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

### 預計解決的 `docs/limitations.md` 條目

- 「Bindings 和 DOM API」的 `navigator`：移除「沒有 `plugins`、`mimeTypes`、`javaEnabled()`、`pdfViewerEnabled`」，改註記已照 HTML §8.9.1.5 暴露標準 PDF viewer 清單（`pdfViewerEnabled = true`、5 筆 `Plugin` 與 2 筆 `MimeType`；尚無內建 PDF 檢視器）以及 `sendBeacon()`（與 `fetch(keepalive)` 共用 per-`ExecutionContext` 64 KiB 配額）。
- 「Bindings 和 DOM API」／HTML 元素：若無既記缺項則於適當位置記錄 `innerText`／`outerText` 剩餘邊角限制（若有）。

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
  - `Plugin`：持有 `navigator: Member<Navigator>`、`index: u8`（`0..5`）與固定 2 槽惰性快取 `[Option<Member<MimeType>>; 2]`（各 `Plugin` 擁有指向自身 `enabledPlugin` 或共用 `MimeType` 集合；依 HTML §8.9.1.5 與 WPT `plugins-and-mimetypes.html`，`navigator.mimeTypes[j].enabledPlugin === navigator.plugins[0]`，`plugin.item(j).type === navigator.mimeTypes[j].type`）。
  - `MimeType`：持有 `navigator: Member<Navigator>`、`plugin: Member<Plugin>`、`index: u8`（`0..2`）。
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
  - `ExecutionContext` 維護 `inflight_keepalive_bytes: Cell<usize>`（或 `RefCell` 與 `inflight_keepalive_map: HashMap<u64, usize>` 依請求編號記錄已扣額度，避免重複扣減或溢位，整數算術使用 `checked_add`／`saturating_sub`）。
  - `sendBeacon()` 與 `fetch(..., { keepalive: true })` 啟動前皆檢查：若負載長度 `len > 0` 且 `inflight + len > MAX_KEEPALIVE_BYTES`：
    - `sendBeacon()` 同步回傳 `false`（不發請求、不扣額度）；
    - `fetch(..., { keepalive: true })` 回傳 rejected `TypeError` Promise（符合 Fetch §4.5）。
  - 當 `len == 0` 時，即使 `inflight == MAX_KEEPALIVE_BYTES`，`inflight + 0 <= MAX_KEEPALIVE_BYTES` 仍放行（對應 `beacon-basic.https.window.js`）。
  - 請求完成、失敗或中止時，依請求編號從 `inflight_keepalive_map` 移除並扣回 `inflight_keepalive_bytes`。
- **`navigator.sendBeacon(url, data?)` 演算法（`crates/dom_api/src/navigator.rs`／`fetch.rs`）**：
  - 僅暴露於 `Window` 的 `Navigator`（不暴露於 `WorkerNavigator`、不進 WIT），參數 `(url: USVString, data?: BodyInit? = null) -> bool`。
  - 步驟依 W3C Beacon §3.1：
    1. 取得 `this` 所屬 `Window` 的 `Document` 與 relevant settings object 的 API base URL；解析 `url`（失敗丟 `TypeError`，注意 WPT `beacon-url-encoding-euc-kr.https.html` 驗證 URL 以 UTF-8 解析而非文件編碼）。
    2. 檢查解析後 URL scheme 必為 `"http"` 或 `"https"`（否則丟 `TypeError`）。
    3. 若 `data` 非 `null`/`undefined`：呼叫 `dom_api::body::extract_body` 取出 `ExtractedBody`；若為 `ExtractedBody::Stream`（`ReadableStream`）立刻丟 `TypeError`；否則取得 `BodyData` 與 `content_type: Option<String>`，以 `BodyData::total_len()` 取得精確 byte 長度（含遠端 `Blob` 亦為 O(1) 零同步讀取）。
    4. 計算 `transmitted_bytes` 並向 `ExecutionContext` 檢查 64 KiB keepalive 配額；超限立即回傳 `false`。
    5. 決定 `RequestMode`：若 `content_type` 為 `None` 或 `protocol::network::is_cors_safelisted_request_header("content-type", ct)` 為真則設為 `RequestMode::NoCors`，否則設為 `RequestMode::Cors`。
    6. 建構 `FetchRequest`：`method = "POST"`、`keepalive = true`、`credentials = RequestCredentials::Include`、`redirect = RequestRedirect::Follow`、`cache = RequestCache::Default`、`referrer = document_referrer_url(...)`、`referrer_policy` 取文件當下快照、`headers` 在有 `content_type` 時附掛 `("Content-Type", ct)`、`is_xhr = false`，加上 `is_beacon: true`（或 `FetchKind::Beacon`）不建 Promise 且完成時丟棄回應 body 只釋放配額。
    7. 透過 `#[then_script]`（或既有操作尾端 `send_fetch_requests` 沖刷機制）確保在 `sendBeacon()` 返回 JS 之前，請求已透過 `LoadSink` 送入 Browser 的 `IoThreadHost`，使緊接著執行的 `iframe.remove()` 或頁面導覽離開不會取消該 keepalive 請求。
    8. 回傳 `true`。
- **Renderer／Browser 核對（`crates/renderer/src/loader.rs`、`crates/browser/src/render_process_host.rs`）**：
  - 確認 `is_beacon` 請求走既有 `RendererHostMsg::FetchResource`（`stream_response: false`、`keepalive: true`、`destination: RequestDestination::Empty`），回應回來時通知 `dom_api` 釋放該 `request_id` 的 keepalive 配額並丟棄回應內容；若文件已卸載，`CancelResource { client_gone: true }` 保留 Browser 端 `outlives_client` 繼續完成請求（含 redirect 與 CORS preflight）。

### 3. HTML §3.2.6.1 `HTMLElement.innerText` 與 `outerText`（`crates/layout`、`crates/renderer`、`crates/dom_api`）

- **`crates/layout` 的 `inner_text` 模組**：
  - 新增 `BoxTree::rendered_text(&self, cx: &dom::Cx<'_, '_>, element: NodeId) -> Option<String>`，並透過 `FrameLayout::rendered_text(&self, cx: &dom::Cx<'_, '_>, element: NodeId) -> Option<String>` 暴露給 `dom_api`（`renderer::frame_view` 委派至 `BoxTree`）。
  - **是否被渲染判定（HTML §3.2.6.1 step 1）**：若 `element` 未連線、無 layout，或在 `BoxTree` 中無對應渲染節點且不是已渲染的 `display: contents` 元素（例如本身或祖先為 `display: none`，或位於不產生盒子的元素內部），回傳 `None`，由 `dom_api` 直接回退 `textContent`。
  - **渲染文字收集（HTML §3.2.6.1 "rendered text collection steps"）**：
    - 沿 DOM 樹序走訪子孫，輸出混合項列 `Vec<Item>`（`Text(String)` 或 `RequiredLineBreak(u8)`）：
      - **Text node**：查 `BoxTree` 中該 text node 所屬的 `InlineContent`；若無渲染盒或樣式 `visibility != Visible`（`Hidden`／`Collapse`）則略過；否則從 `InlineLayout::text` 依該 text node 的 run 範圍切出已做完 CSS Text 3 空白摺疊與 `text-transform` 的文字（跳過 `controls` bidi 控制字元與 pseudo-element runs，並依 CSS Text 3 去除軟換行尾端懸掛空白與處理保留換行）。
      - **`<br>`**：若已渲染且 `visibility == Visible`，推進 `Item::Text("\n")`。
      - **不可進子孫的元素／replaced 控制項**：`<textarea>`、`<input>`、`<img>`、`<canvas>`、`<iframe>`、`<svg>`、`<noscript>`、`<script>`、`<style>`、`<template>` 等依規範不收集一般子孫文字；`<select>` 依 HTML §3.2.6.1 僅收集其下 `<option>` 與 `<optgroup>` 子孫之文字（每個 `<option>` 作為獨立換行區塊，配合 `getter-tests.js` 核對細節）。
      - **CSS `table-cell`**：若可見且不是該 `table-row` 中最後一個可見 cell，於其子項尾端附加 `Item::Text("\t")`。
      - **CSS `table-row`**：若可見且不是該 table／row-group 最後一個可見 row（含 `visibility: collapse` 隱藏列跳過），於其子項尾端附加 `Item::Text("\n")`。
      - **`<p>` 元素**：若已渲染，於其子項前後各加 `RequiredLineBreak(2)`。
      - **Block-level 容器**（`display` 為 `block`、`flex`、`grid`、`table`、`table-caption`、`list-item`、`flow-root` 等非 inline／非 `display: contents`／非 `inline-block`/`inline-flex`/`inline-grid`/`inline-table`）：於其子項前後各加 `RequiredLineBreak(1)`。
      - **浮動／絕對定位元素與 `::before`/`::after`**：不將 CSS generated content（`::before`/`::after`/`::marker`）的文字加入輸出（僅尊重它們在 `InlineContent` 中已對相鄰真實 text node 產生的空白摺疊效果）。
    - **收尾正規化**：移除開頭與結尾所有 `RequiredLineBreak`（與空字串相鄰折疊後再移），將連續多個 `RequiredLineBreak(a), RequiredLineBreak(b)` 合併為 `max(a, b)` 個 `'\n'`，串接成最終 `String`。
- **Getter 與 Setter（`crates/dom_api/src/element.rs` 與 `interfaces.rs`）**：
  - `HTMLElement` 新增：
    - `#[ce_reactions] attribute innerText: LegacyNullToEmptyString`（僅 JS、不進 WIT）；
    - `#[ce_reactions] attribute outerText: LegacyNullToEmptyString`（僅 JS、不進 WIT）。
  - **Getter**：先檢查 `is_connected` 與是否有 layout，若有則 `update_style_and_layout` 並呼叫 `FrameLayout::rendered_text`；回傳 `None` 時依 HTML §3.2.6.1 直接回傳 `node::text_content`（不摺疊空白）。
  - **`rendered_text_fragment(cx, document, value)`（HTML §3.2.6.1）**：建立 `DocumentFragment`，掃描 `value`，遇 `\r\n`、`\r`、`\n` 即先將累積的非空文字建為 `Text` 節點附加，再建 HTML `<br>` 元素附加；尾端非空文字建為 `Text` 節點附加（空字串回傳空 fragment）。
  - **`innerText` setter**：呼叫 `rendered_text_fragment` 並以 `replace_all` 取代 `this` 的全部子節點（`[CEReactions]`，空字串清空子節點）。
  - **`outerText` setter**：若 `this` 無 parent 丟 `NoModificationAllowedError` `DOMException`；記下 `prev = previous_sibling` 與 `next = next_sibling`；建立 `fragment = rendered_text_fragment(...)`，若 fragment 無子節點則先插入一個空 `Text("")` 節點；以 `replace` 將 `this` 換成 `fragment`；依 HTML §3.2.6.1 合併邊界相鄰 `Text` 節點（若新插入尾端與 `next` 同為 `Text` 則合併並移除 `next`；若 `prev` 與新插入開頭同為 `Text` 則合併入 `prev` 並移除重複節點）。

### 測試

- **單元與整合測試**：
  - 第 1 階段：`crates/dom_js` 新增 `navigator_plugins.rs` 測試 `pdfViewerEnabled`、`plugins`（5 項順序／屬性／`item`/`namedItem`/indexed/named/`refresh`/`[LegacyUnenumerableNamedProperties]` 不可列舉）、`mimeTypes`（2 項／`enabledPlugin === plugins[0]`）、`javaEnabled()`、`[SameObject]` 與 `--expose-gc` 強制 GC 存活；同步更新 `dom_api::table` 與 `dom_wasm::wit` 黃金介面檢查（確認 WIT 零變動）。
  - 第 2 階段：`crates/dom_js` 與 `crates/browser`／`crates/shell` 整合測試：`sendBeacon()` 各型別 `BodyInit`（`null`/空字串/字串/`ArrayBuffer`/`Uint8Array`/`Blob`/`FormData`/`URLSearchParams`）、`ReadableStream` 與非 HTTP(S) URL 丟 `TypeError`、64 KiB 累計配額（滿額時 0 bytes 仍 `true`、1 byte `false`、回應完成後釋放配額）、與 `fetch(keepalive)` 共用配額、CORS safelisted `no-cors` vs 非 safelisted `cors` preflight＋`credentials: include`、以及 `iframe.remove()` 後 Browser 仍送完請求。
  - 第 3 階段：`crates/layout` 單元／整合測試與 `crates/dom_js` 整合測試：`innerText`/`outerText` getter（未連線／`display: none` 回退 `textContent`、`display: contents`、`visibility: hidden`/`collapse`、`white-space` 全模式、`text-transform`、`<br>`、`<p>`、block 合併換行、表格 `\t`/`\n`、`<select>`/`<option>`、`<textarea>`/`<input>`、`::before`/`::after` 不輸出）與 setter（`\r\n`/`\r`/`\n` 轉 `<br>`、空字串、`outerText` 無 parent 丟 `NoModificationAllowedError`、相鄰 `Text` 合併、`[CEReactions]`）。
- **WPT**：
  - 第 1 階段：跑並納管 `html/webappapis/system-state-and-capabilities/the-navigator-object/plugins-and-mimetypes.html`（並複驗同目錄既有測試）。
  - 第 2 階段：跑並納管 `beacon/` 全目錄（並複驗 `fetch/api/basic/keepalive.any.js`）。
  - 第 3 階段：跑並納管 `html/dom/elements/the-innertext-and-outertext-properties/` 全目錄。
- **情境、展示與 Mutation test**：
  - 每階段獨立撰寫與執行 mutation test，確保每條核心邏輯由測試守住。
  - 第 3 階段於 `resources/demo.html` 補展示區塊並新增情境測試；因第 1 階段新增 `PluginArray`／`MimeTypeArray`／`Plugin`／`MimeType` 四個 GC 物件，整份 RFC merge 回 `main` 後於 GitHub Actions 手動觸發 `nightly.yml`（`gc`）。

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

## 待決定

無（核心設計已全數確認；各階段實作細節若有跨模組取捨再於該階段開始前確認）。

## 之後的可能

- 以同一套 `layout` `InlineContent`／`TextSource` 底座另行實作 Range-based `TextIterator`，使 `Selection.toString()` 改為輸出排版後文字。
- Browser 側跨 `ExecutionContext` 的全域 keepalive 配額與 [RFC 0211](../0211-request-results-and-budgets/README.md) 預算表整合。
- 內建 PDF 檢視器。
