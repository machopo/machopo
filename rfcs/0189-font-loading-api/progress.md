# RFC 0189 的進度：CSS Font Loading API（`FontFace`、`FontFaceSet` 與 `document.fonts`）

開始日期：2026-12-10

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 1. `#[setlike]` 基礎建設 + `dom`／`dom_api`／`dom_js` 核心介面 | ✅ 完成 | 2026-12-10 |
| 2. 窄 host 邊界 + `renderer::WebFontStore` 整合與非同步載入 | ⬜ 未開始 | — |
| 3. WPT、demo、情境測試與文件收尾 | ⬜ 未開始 | — |

## 驗收

| 項目 | 怎麼驗證 |
| --- | --- |
| WebIDL `#[setlike]` 契約（`entries`／`keys`／`values`／`forEach`／`[Symbol.iterator]`） | `dom_js` 單元／整合測試（階段 1 已驗證）、`css/css-font-loading/idlharness.https.html`（階段 3） |
| `FontFace`／`FontFaceSetLoadEvent` 建構子與 descriptor 驗證／讀寫 | `dom_api`／`dom_js` 測試（階段 1 已驗證）、WPT（階段 3） |
| `FontFaceSet` 集合操作（含 `delete()`／`clear()` 忽略 CSS-connected 項目） | `dom_js` 測試（階段 1 已驗證）、整合測試（階段 2）、WPT（階段 3） |
| `BufferSource` 建構即快照並走背景 `FontDecoder`（成功與 `SyntaxError` 失敗） | 階段 1 已驗證快照隔離與非固定 buffer 拒絕；階段 2 驗證背景解碼；階段 3 納管 WPT |
| 遠端 `face.load()` 共用 `FontResourceCache`、孤立 `FontFace` 不延遲文件 `load` 且載入期不被 GC 提前回收 | 整合測試（階段 2） |
| `font-display` `Failure` 繪製期間與下載／解碼成功狀態分離 | 整合測試（階段 2） |
| CSS-connected `@font-face` 同步、身分保留、規則移除與 descriptor 反向更新 | 整合測試（階段 2）、WPT（階段 3） |
| `document.fonts.load()`／`check()`、`ready` Promise 與 `loading`／`loadingdone`／`loadingerror` 事件順序 | 階段 1 已驗證 `ready` 世代切換、主動 settle 與 `onloading*` handler；階段 2 補完整配對與派發；階段 3 納管 WPT |
| `<canvas>` 2D 套用 script-added `FontFace` 與卸載釋放 | 整合測試（階段 2）、`about:demo` 與情境測試（階段 3） |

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
