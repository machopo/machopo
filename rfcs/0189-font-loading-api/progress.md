# RFC 0189 的進度：CSS Font Loading API（`FontFace`、`FontFaceSet` 與 `document.fonts`）

- 開始日期：2026-12-10
- 完成日期：2026-12-11（macOS Apple Silicon）

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 1. `#[setlike]` 基礎建設 + `dom`／`dom_api`／`dom_js` 核心介面 | ✅ 完成 | 2026-12-10 |
| 2. 窄 host 邊界 + `renderer::WebFontStore` 整合與非同步載入 | ✅ 完成 | 2026-12-11 |
| 3. WPT、demo、情境測試與文件收尾 | ✅ 完成 | 2026-12-11 |

## 驗收

| 領域與項目 | 怎麼驗證 |
| --- | --- |
| 介面表與巨集：`#[pairs]`／`#[setlike]` 互斥驗證、`FontFace`／`FontFaceSet`／`FontFaceSetLoadEvent` 宣告與 `TypedVisitor::setlike` | `cargo test -p dom_api_macros -p dom_api` |
| WebIDL 契約與 JS 綁定：`#[setlike]`（`.name`／`.length`／descriptor／`[Symbol.iterator] === values`／`keys !== values`／`%FontFaceSetIteratorPrototype%`／`entries` `[v, v]`／`forEach` 與 `thisArg`）、`dom_js` 匿名 `setlike` 檢查、`dom_wasm` WIT 未匯出 | `cargo test -p dom_js --test it font_loading::`、`cargo test -p dom_js --test it wrappers::the_tables_members_are_webidl_shaped`、`cargo test -p dom_wasm --test it wit::a_guest_gets_the_plain_members`、`python3 scripts/test.py wpt --processes 8 css/css-font-loading/idlharness.https.html` |
| 核心語意與 GC：`document.fonts` 惰性配置與 `[SameObject]`、`FontFace`／`FontFaceSetLoadEvent` 建構子、6 個 descriptor 讀寫與非法語法（設空 descriptor 與 `SyntaxError`）、省略未實作欄位、相對 URL 依 base URL 解析、`BufferSource` 視圖於 descriptor getter 後快照並拒絕 resizable `ArrayBuffer`、CSS-connected 排序與 `delete()`／`clear()` 保護、跨文件 CSS-connected `add()` 拋 `InvalidModificationError`、`load()`／`check()` 拒絕 CSS-wide keyword 與 `var()`、孤立載入中 `FontFace` 跨 `gc()` 存活並於 settle 後釋放 root、同週期追加載入批次守衛與預先物化巢狀 `@media` wrapper 同步 | `cargo test -p dom_js --test it font_loading::` |
| 字型配對與繪製資格：`DocumentFontSet::match_font_faces()` 依 CSS Fonts 4 §5.2 排序、納入 `Loaded + Failure` 與 `Failed`、依 encounter 順序對 code point 與 `face_id` 去重，以及 `StoredFace::is_eligible()` 排除 `Loaded + Failure` 不晚換字 | `cargo test -p text --lib document_fonts::tests::match_font_faces_ranks_dedups_and_shaping_skips_loaded_in_failure_period` |
| `WebFontStore` 執行期：`BufferSource` 繞過 URL 快取並於解碼失敗回 `SyntaxError`、孤立載入不阻塞 `has_pending_load`、`font-display: optional` 進入 `Failure` 後晚到解碼回報 `Loaded` 不晚換字／被動失敗停試備援並回報 `NetworkError`／主動 `load_face` 續試備援、`sync_rules` `Arc::ptr_eq` 優先配對與空規則保留 script 字型、`update_face_descriptors` 同步刷新 `doc.rules`、跨文件 attach／detach／clear 與 `pending_recheck_load`、`release_document` 清理，以及 `take_loading_status_changes` 僅汲取目標文件 `Loading` 項目 | `cargo test -p renderer --lib web_fonts` |
| 端對端 HTTP 與背景解碼：`ArrayBuffer`／offset `Uint8Array`（建構後寫入隔離）與 DOM／`<canvas>` 2D 寬度、無效與空 buffer `SyntaxError`、遠端快取去重／fallback／`NetworkError`、孤立載入不阻塞 `window.onload` 且無事件與加入即套用、`<style>` 立即同步與無關編輯身分保留、頂層與預先物化 `@media` 雙向 descriptor 同步、移除規則斷線保留狀態、`unicode-range`／`bolder`／無 root element／防竄改聚合（`Promise.all` 與 `Array.prototype[0]`）、合併事件順序（含 `onloading` 追加載入與快取命中）、跨文件 iframe 附掛，以及 `document.fonts.ready` 讀取時 flush layout 啟動使用中 script 字型 | `cargo test -p shell --test it web_fonts` |
| 視窗情境：`about:demo` `#font-loading-demo` 由內嵌 WOFF 1.0 建構 `new FontFace("DemoApiBlock", arrayBuffer)`、`await face.loaded`、`document.fonts.add()`／`delete()` 切換像素差異與 `document.fonts.ready`（並回歸 `#web-fonts-demo`） | `python3 scripts/test.py scenarios web-fonts font-loading` |
| WPT：新納管 19 支 `css/css-font-loading/`（18 支全過 + `idlharness.https.html` 85/143 subtests，其餘 58 筆為刻意省略之未實作 descriptor 與檢視介面），以及 63 支已刪除／更新 `.ini` 之既有測試 | `python3 scripts/test.py wpt --processes 8 css/css-font-loading/` |

## 做過的檢查

- **平台與確認決定**：於 macOS Apple Silicon 分三階段完成全部確認決定：`1A`、`2A`、`3A`、`4A`、`5A`（2026-12-10，前置 RFC 提交 `ad6671c9` 並自其建立 `0189` branch）、`1-1A`、`1-2A`（2026-12-10，階段 1 提交 `78c1f1df`）、`2-1A`、`2-2A`、`2-3A`、`2-4A`（2026-12-11，階段 2 提交 `cef3e3c9`）。
- **實作過程中由測試／WPT 抓出並修正的項目**：
  1. 依 `idlharness.js` `test_member_setlike` 修正 `setlike<V>`：`entries`／`keys`／`values` 各自保有對應 `.name`，僅 `[Symbol.iterator] === values`。
  2. `dom_api::font_loading::face_load` 等處完成後，階段 2 端對端測試抓出 `FontFaceSet.load()` 初版沿用了僅在模組上下文安裝的 `bindings::PromiseResolvers`，在一般視窗會回傳 `undefined`；已改存於 `dom_js::State::font_load_promises`（比照 `when_defined`）。
  3. 階段 2 端對端測試抓出 `dom::Cx::replace_document_font_face_rule()` 初版對樣式表與已物化 `CssRule` wrapper 各呼叫了一次 `replace_font_face_in_rule()`，導致父層 `@media` wrapper 持有不同 `Arc`、後續 CSSOM 修改無法寫回；已改為直接將存入 `updated_contents` 的同一份 `CssRule` `Arc` 遞迴套用至已物化 wrapper。
  4. 階段 3 試跑 WPT 時抓出 `document.fonts.ready` 僅呼叫 `update_style`，尚未觸發 layout 來啟動頁面文字實際參考的 `unloaded` 字型；已於 `set_ready` 改呼叫 `update_style_and_layout_for_selected` 並新增 `FontLoadingHost::take_loading_status_changes` 僅汲取該文件 `Loading` delta（保留 settled 項目供 `apply_font_loading_updates` 沖刷已物化 JS `loaded` resolver）。
  5. 階段 1 clippy 將 `Cx::alloc_font_face` 9 個參數收攏為私有 `NewFontFace`；階段 3 clippy 將 `ensure_synced` 的 `flush_layout.then(...).unwrap_or_default()` 改寫為 `if ... else`。
- **Mutation test（三階段合計 44/44 caught，暫存 `mutants-1.toml`／`mutants-2.toml`／`mutants-3.toml` 皆已刪除，且確認 `target/mutate/originals/` 不存在）**：
  - 階段 1（22 條）：移除 `crates/css/src/font_face.rs` 等價突變對應的冗餘前置空白守衛後首輪 21/22 caught；補上 `font_face_set_delete_settles_ready_without_rereading_getter` 後 `--only` 重跑 1/1 caught，合計 **22/22 caught**。
  - 階段 2（20 條，涵蓋 `text`、`renderer`、`dom`、`dom_api`、`dom_js`）：**20/20 caught**（5m53s）。
  - 階段 3（2 條，涵蓋 `WebFontStore::take_loading_status_changes` 與 `dom_api::font_loading::set_ready` 的 layout flush）：**2/2 caught**（49s）。
- **情境測試與視窗手動確認**：
  - `python3 scripts/test.py scenarios web-fonts font-loading`（最終執行檔）：**2 runs, 0 failed**（未動到視窗層，未另跑 `--window`）。
- **WPT（`--no-build --processes 8`）**：
  - 全目錄試跑 `css/css-font-loading/`（32 支）：18 支全過、`idlharness.https.html` 85/143 subtests 通過（範圍內介面與 `setlike<FontFace>` 全過，其餘 58 筆為依 `1-2A` 省略的未實作 descriptor 與檢視介面），一併納管共 **19 支**至 `tests/wpt/include.txt` 並新增 `tests/wpt/metadata/css/css-font-loading/idlharness.https.html.ini`。
  - 暫不納管其餘 13 支：`fontface-override-descriptors.html`、`fontface-override-descriptor-getter-setter.sub.html`、`fontface-size-adjust-descriptor.html`（metric override）、`fontface-font-variation-settings-persisted-js-api.html`（`variationSettings`）、`fontface-css-connected-descriptors.html` 與 `fontface-descriptor-updates-2.html`（`ascentOverride`／`featureSettings` 等省略 descriptor）、`fontface-width.html` 與 `font-face-width-descriptor-aliasing.html`（`width` JS 別名屬性）、`fontfaceset-load-css-wide-keywords.html` 與 `fontfaceset-load-var.html`（含 worker subtest，尚無 `WorkerGlobalScope.fonts`）、`fontface-invalid-family.tentative.html`（tentative）、`fontface-load-in-modal-dialog.html`（非本 RFC 範圍），以及 `fontface-descriptor-updates.html`（字型已載入，僅 `<b>weight</b>` 對應 `weight: 700` descriptor 的靜態字型合成粗體差 358 px）。
  - 重跑受影響的 84 支既有測試（71 支 `.ini` 提及 `FontFace`／`document.fonts` + 13 支測試檔內含 `document.fonts`／`new FontFace`）：**刪除 46 份已全過 `.ini`**（31 支 `html/canvas/element/text/2d.text.*` 與 15 支跨目錄測試：`layer-cssom-order-reverse`、`contain-{layout,paint}-dynamic-001`、`display-contents-table-003`、`marker-intrinsic-contribution-001`、`css-shadow/font-face-{002,003,004,006}`、`colgroup-col`、`table-limited-quirks`、`vertical-align-top-bottom-001`、`text-overflow-017`、`range-bounding-client-rect-rtl-ligature-split`、`input-date-no-resize-on-hover`）、**更新 12 份 `.ini`**（並清理 6 份已改 `.ini` 與 5 份 `css/css-shadow/font-face-{001,005,007,008,009}.html.ini` 的過時 `document.fonts` 註解）。另抽驗 20 支含 `.ini` 且引用 `check-layout-th.js` 的測試，異動項目皆已涵蓋於上述 84 支內。
  - 最終驗證 82 支新納管與異動 `.ini` 測試：**415 checks（333 subtests、82 tests），415 expected，0 unexpected**（4.06s）。
- **最終靜態檢查與 workspace 測試**：
  - 改動／新增檔案 LF 檢查：通過（無 CRLF）。
  - `python3 scripts/sanity.py`（`deps`、`spans`、`boundary`、`unsafe`、`tests`、`numerics`、`docs`）：全數通過（607 docs）。
  - `cargo fmt --check`：通過。
  - `cargo clippy --workspace --all-targets -- -D warnings`：通過（0 警告，7.93s）。
  - `cargo test --workspace --no-fail-fast`：67 suites，**6959 passed、1 failed、2 ignored**（本 RFC 相關所有 crate 均 0 失敗；唯一失敗項目重跑 `1 passed, 0 failed`）。
- **不穩定的測試**：
  - `ipc` `inherited_pipe::children_started_at_once_each_have_their_own_ends_alone`（階段 2 全 workspace 並行負載下回傳 `Some(9)`，單獨重跑 0.01s 通過；階段 3 全量一次通過）。
  - `shell` `webdriver::frames_of_another_site_are_worked_in`（階段 2 與階段 3 全 workspace 並行負載下偶發 HTTP 400 `element not interactable`，單獨重跑均通過：2.75s／2.69s）。
- **待辦提醒**：因新增三個 `GcObject` 型別（`FontFace`、`FontFaceSetData`、`FontFaceSetLoadEventData`），merge 回 `main` 後請於 CI 手動觸發 `gc.yml`。
