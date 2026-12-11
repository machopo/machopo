# RFC 0189 的進度：CSS Font Loading API（`FontFace`、`FontFaceSet` 與 `document.fonts`）

開始日期：2026-12-10

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 1. `#[setlike]` 基礎建設 + `dom`／`dom_api`／`dom_js` 核心介面 | ✅ 完成 | 2026-12-10 |
| 2. 窄 host 邊界 + `renderer::WebFontStore` 整合與非同步載入 | ✅ 完成 | 2026-12-11 |
| 3. WPT、demo、情境測試與文件收尾 | ⬜ 未開始 | — |

## 驗收

| 項目 | 怎麼驗證 |
| --- | --- |
| WebIDL `#[setlike]` 契約（`entries`／`keys`／`values`／`forEach`／`[Symbol.iterator]`） | `dom_js` 單元／整合測試（階段 1 已驗證）、`css/css-font-loading/idlharness.https.html`（階段 3） |
| `FontFace`／`FontFaceSetLoadEvent` 建構子與 descriptor 驗證／讀寫 | `dom_api`／`dom_js` 測試（階段 1 已驗證）、WPT（階段 3） |
| `FontFaceSet` 集合操作（含 `delete()`／`clear()` 忽略 CSS-connected 項目） | `dom_js` 測試（階段 1 已驗證）、`shell` 整合測試（階段 2 已驗證）、WPT（階段 3） |
| `BufferSource` 建構即快照並走背景 `FontDecoder`（成功與 `SyntaxError` 失敗） | 階段 1 已驗證快照隔離與非固定 buffer 拒絕；階段 2 已驗證背景解碼與 `SyntaxError`；階段 3 納管 WPT |
| 遠端 `face.load()` 共用 `FontResourceCache`、孤立 `FontFace` 不延遲文件 `load` 且載入期不被 GC 提前回收 | `dom_js`、`renderer` 與 `shell` 整合測試（階段 2 已驗證） |
| `font-display` `Failure` 繪製期間與下載／解碼成功狀態分離 | `text` 與 `renderer` 單元測試（階段 2 已驗證） |
| CSS-connected `@font-face` 同步、身分保留、規則移除與 descriptor 反向更新 | `dom_js`、`renderer` 與 `shell` 整合測試（階段 2 已驗證，含巢狀 `@media`）、WPT（階段 3） |
| `document.fonts.load()`／`check()`、`ready` Promise 與 `loading`／`loadingdone`／`loadingerror` 事件順序 | 階段 1 已驗證 `ready` 世代切換與 handler；階段 2 已驗證完整配對、防竄改聚合與合併派發順序；階段 3 納管 WPT |
| `<canvas>` 2D 套用 script-added `FontFace` 與卸載釋放 | `renderer` 與 `shell` 整合測試（階段 2 已驗證）、`about:demo` 與情境測試（階段 3） |

## 做過的檢查

### 前置作業（2026-12-10，macOS Apple Silicon）
- 確認高階設計決定 `1A`、`2A`、`3A`、`4A`、`5A`（依 `idlharness.js` 修正 `setlike<V>` 描述：`entries`／`keys`／`values` 各自保有 `.name`，僅 `[Symbol.iterator] === values`）。
- 將本地 `main` fast-forward 至 `origin/main`（`b8ad6884`），提交並推送 RFC 0189 至 `origin/main`（`ad6671c9`），`python3 scripts/sanity.py docs` 通過（606 docs）。自 `ad6671c9` 建立 `0189` branch。

### 階段 1（2026-12-10，macOS Apple Silicon）
- 確認微決定 `1-1A`（`%<Interface>IteratorPrototype%` + 即時 index 查詢，直接參數化複用 `crates/dom_js/src/pairs.rs` 的 `install_setlike`）與 `1-2A`（只暴露已實作排版的 6 個 descriptor，省略未實作的 5 個，與 `CSSFontFaceDescriptors` 對齊）。
- **新增／更新測試**：
  - `crates/dom_js/tests/it/font_loading.rs`（10 項整合測試）：`document.fonts` 惰性配置與 `[SameObject]`、`FontFaceSet` 不可建構、`FontFace` 預設值／6 個 descriptor 讀寫與序列化／省略 5 個未實作欄位／省略 `variant`、相對 URL 依文件 base URL 解析、無效建構輸入（含泛型族名、空字串、非法 descriptor、`!important`）設空 descriptor 與 `SyntaxError` rejection、`BufferSource` 視圖於 descriptor getter 之後快照並隔離後續寫入、拒絕 resizable `ArrayBuffer`、`#[setlike]` 契約（`.name`／`.length`／descriptor／`[Symbol.iterator] === values`／`keys !== values`／`%FontFaceSetIteratorPrototype%`／`entries` `[v, v]`／`forEach(v, v, set)` 與 `thisArg`／非法 receiver 與 callback 拋 `TypeError`）、CSS-connected 排序與 `delete()`／`clear()` 保護、同文件 CSS-connected `add()` no-op、跨文件 CSS-connected `add()` 拋 `InvalidModificationError`、移除後解除連線可再加入、`ready` 世代切換與 `delete()`（不重讀 `.ready` getter）／`clear()` 主動 settle、`Loaded` 與 `NetworkError` `loaded` settle、`FontFaceSetLoadEvent` 建構子與 `FrozenArray`、`onloading`／`onloadingdone`／`onloadingerror` handler、以及強制 `gc()`。
  - `crates/dom_api_macros/src/lib.rs`：新增 `#[pairs]` 與 `#[setlike]` 不可並用測試並更新屬性錯誤訊息斷言。
  - 同步既有的介面清單測試：`crates/dom_api/tests/it/main.rs`（`ObjectRef::FontFace`）、`crates/dom_api/tests/it/table.rs`、`crates/dom_js/tests/it/wrappers.rs`（略過匿名 `member.setlike`）、`crates/dom_wasm/tests/it/wit.rs`（確認 `FontFace`／`FontFaceSet`／`FontFaceSetLoadEvent` 與 `Document.fonts` 未匯出至 WIT）。
- **Mutation test（`rfcs/0189-font-loading-api/mutants-1.toml`）**：
  - 首輪發現 `css_parse_and_set_allows_whitespace` 為等價突變（`parse_descriptor_value` 底下各 descriptor parser 本身皆拒絕空／純空白字串），移除 `crates/css/src/font_face.rs` 中冗餘的前置空白守衛並自 spec 移除該條。
  - 執行 22 條：`21 caught, 1 missed`（`font_face_set_delete_skips_ready_settle` 露出原測試在 `delete()` 後立刻重讀 `document.fonts.ready` 觸發 getter 補 resolve 的缺口）。補上 `font_face_set_delete_settles_ready_without_rereading_getter` 後以 `--only` 重跑 `1/1 caught`，合計 **22/22 caught**。
  - 確認 `target/mutate/originals/` 不存在，所有檔案皆已還原。
- **靜態檢查與測試數字**：
  - `python3 scripts/sanity.py`：`deps`、`spans`、`boundary`、`unsafe`、`tests`、`numerics`、`docs`（607 docs）全數通過。
  - `cargo fmt --check`：通過。
  - `cargo clippy --workspace --all-targets -- -D warnings`：通過（0 警告，54.52s；過程中將 `alloc_font_face` 9 個參數收攏為私有 `NewFontFace` 結構）。
  - `cargo test -p dom_api_macros -p dom_api`：通過（`dom_api` 單元 53 passed、整合 250 passed；`dom_api_macros` 29 passed）。
  - `cargo test --workspace --no-fail-fast`：67 suites，6948 passed、2 failed、2 ignored（失敗皆為既有測試清單未同步：`wrappers::the_tables_members_are_webidl_shaped` 與 `wit::a_guest_gets_the_plain_members`；補齊清單後個別重跑兩項皆通過 `1 passed, 0 failed`，未動到任何產品碼）。
- **視窗手動確認**：本階段尚未接上 `renderer` 載入與繪製，無畫面變更（留待階段 3）。
- **不穩定的測試**：無。

### 階段 2（2026-12-11，macOS Apple Silicon）
- 確認微決定 `2-1A`（專屬 `dom_api::FontLoadingHost` 窄 trait，無預設空實作，由 `FrameLayout::font_loading` 單一入口暴露）、`2-2A`（沿用 `WebFontStore` 單調 `face_id`，`sync_rules` 先比 `Arc::ptr_eq` 再退回 `FaceSignature`，CSS-connected `FontFace` 與 `CSSFontFaceRule` 雙向 COW 同步並保留 `===` 身分）、`2-3A`（`load()`／`check()` 先 `update_style`，複用 `css::parse_canvas_font` 與 `text::DocumentFontSet::match_font_faces`，相對字重以 `document.documentElement` 為基準並退回 `css::canvas_font_parent()`）、`2-4A`（每份 `FontFaceSet` 單一合併 `ElementTaskKind::FontLoading` task，`FONT_LOADING = 21`，依序派發 `loading` → 再次確認無載入中項目後切回 `"loaded"` → `loadingdone` → 非空 `loadingerror` → resolve 當代 `ready`）。
- **實作重點與過程中修掉的問題**：
  - `crates/text/src/document_fonts.rs`：`StoredFace::is_eligible()` 在 `Loaded` 時額外排除 `AuthorFontDisplayPeriod::Failure`，抽出 `sort_faces_by_distance()` 並新增 `DocumentFontSet::match_font_faces()`（納入 `Loaded + Failure` 與 `Failed`，依 encounter 順序對 code point 與 `face_id` 去重）。
  - `crates/dom/src/{window,cssom,font_loading}.rs`：新增 `FONT_LOADING = 21` / `ElementTaskKind::FontLoading`、遞迴更新文件樣式表 `@font-face` 的 `replace_document_font_face_rule`（修正初版重複呼叫 `replace_font_face_in_rule` 導致巢狀 `@media` wrapper 持有不同 `Arc` 的問題，改直接將存入 `updated_contents` 的 `CssRule` `Arc` 套用到已物化 wrapper）、`active_loading` GC rooting、雙向同步與合併事件批次旗標。
  - `crates/dom_api/src/{layout,font_loading,css_style,text_control,engine,typed,interfaces}.rs` 與 `crates/dom_js/src/{state,front,info_front,listeners,engine}.rs`（以及 `crates/dom_wasm/src/engine.rs` 空白實作）：接上 `FontLoadingHost` 9 個方法、CSSOM 3 處 `@font-face` 寫入掛鉤、跨文件附掛狀態同步、批次 `apply_font_loading_updates`（僅在已物化的 pending `loaded` resolver 實際 settle 時執行 microtask checkpoint），以及以原生 `then2` + null-prototype private slots + `State::font_load_promises`（初版誤用僅在模組上下文安裝的 `bindings::PromiseResolvers`，已改與 `when_defined` 同模式）實作不受 `Promise.all`／`Array.prototype` 竄改影響的 `FontFaceSet.load()` 聚合。
  - `crates/renderer/src/{web_fonts,frame_view,render_thread,render_thread/documents}.rs`：`WebFontStore` 加入 `WaitingBinary`（繞過 URL `FontResourceCache` 送既有惰性 `FontDecoder`，失敗回 `SyntaxError`）、`Loaded.display_failed`、`Failed { error }`、`explicit_load`、`script_faces`／`script_order`（僅附掛項目延遲文件 `load`，卸載或移除最後阻塞字型時設 `pending_recheck_load`），`apply_web_font_update` 即使 `WebFontUpdate` 為空仍沖刷 API delta 以支援孤立 `FontFace`。
- **新增／更新測試**：
  - `crates/text/src/document_fonts.rs`：新增 `match_font_faces_ranks_dedups_and_shaping_skips_loaded_in_failure_period`。
  - `crates/renderer/src/web_fonts.rs`：新增 3 項單元測試（共 11 passed），驗證 binary 繞過 URL 快取與 `SyntaxError`、`font-display: optional` 進入 `Failure` 後延遲解碼／被動失敗／主動 `load_face` 行為、`sync_rules` 的 `Arc::ptr_eq`／空規則保留 script 字型、跨文件 attach／detach／clear 與 `release_document`。
  - `crates/dom_js/tests/it/font_loading.rs`：依 `2-4A` 調整 `font_face_set_ready_promise_transitions_and_load_event_and_handlers`，並新增 3 項整合測試（CSS-wide keyword 與 `var()` 拒絕、孤立載入中 `FontFace` 跨 `gc()` 存活並於 settle 後釋放 root、同週期追加載入批次守衛與預先物化巢狀 `@media` wrapper 同步；共 13 passed）。
  - `crates/shell/tests/it/web_fonts.rs`：新增 `font_loading_api_binary_remote_orphan_and_canvas` 與 `font_loading_api_css_connected_bidirectional_match_and_events` 兩項端對端測試（覆蓋 `ArrayBuffer`／offset `Uint8Array` 與 DOM／`<canvas>` 2D 寬度、無效與空 buffer `SyntaxError`、遠端快取去重／fallback／`NetworkError`、孤立載入不阻塞文件 `load` 且無事件與加入即套用、`<style>` 立即同步與無關編輯身分保留、頂層與預先物化 `@media` 雙向同步、移除斷線、`unicode-range`／`bolder`／無 root element／防竄改聚合、合併事件順序含 `onloading` 追加載入與快取命中、跨文件 iframe 附掛）。
- **Mutation test（`rfcs/0189-font-loading-api/mutants-2.toml`）**：
  - 20 條突變（涵蓋 `text`、`renderer`、`dom`、`dom_api`、`dom_js`），**20/20 caught**（5m53s）；確認 `target/mutate/originals/` 不存在。
- **靜態檢查與測試數字**：
  - 改動／新增檔案 LF 檢查：通過（無 CRLF）。
  - `python3 scripts/sanity.py`：`deps`、`spans`、`boundary`、`unsafe`、`tests`、`numerics`、`docs`（607 docs）全數通過。
  - `cargo fmt --check`：通過。
  - `cargo clippy --workspace --all-targets -- -D warnings`：通過（0 警告，17.58s）。
  - `cargo test --workspace --no-fail-fast`：67 suites，6957 passed、2 failed、2 ignored（詳見下方「不穩定的測試」；兩項皆與本階段無關，個別重跑均 `1 passed, 0 failed`）。
- **視窗手動確認**：留待階段 3 一併擴充 `about:demo` 與情境測試。
- **不穩定的測試**：
  - `ipc` `inherited_pipe::children_started_at_once_each_have_their_own_ends_alone`（全 workspace 並行負載下回傳 `Some(9)` 而非 `Some(0)`；單獨重跑通過 `0.01s`）。
  - `shell` `webdriver::frames_of_another_site_are_worked_in`（全 workspace 並行負載下回傳 HTTP 400 `element not interactable`；單獨重跑通過 `2.75s`）。
