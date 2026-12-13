# RFC 0204：process 邊界規則的靜態與編譯期檢查（K1）

- 開始日期：2026-12-13
- 狀態：✅ 已完成：2026-12-13（Windows 11；驗收與檢查結果見 [progress.md](progress.md)）
- 上層路線圖：[RFC 0203](../0203-process-boundary-roadmap/README.md)（[roadmap.md](../0203-process-boundary-roadmap/roadmap.md) 的 **K1**）

## 摘要

本 RFC 落地 [RFC 0203](../0203-process-boundary-roadmap/README.md) 路線圖第一層的 **K1**：在不一次改完既有 249 列跨行程訊息的前提下，先把能防止新違規進入的**型別、編譯期檢查、`sanity.py` 只能變短清單（ratchet）、不可信輸入 panic lint 與邊界規範文件**立起來。

2026-12-13 確認採用 **`1A`、`2A`、`3A'`、`4A`、`5A+`**（見「已決定的事項」）：

1. **規則 1（大小有界）**：以 `protocol` 的 `MaxWireLen` trait、輕量 proc-macro crate（`protocol_macros` 的 `#[derive(MaxWireLen)]`）與「雙軌制」有界型別（獨立有界容器＋`BoundedWire<T, MAX>`／審計手寫 impl）在編譯期檢查每個訊息 variant 的最壞線材長度不超過 `ipc::core::frame::MAX_PAYLOAD_LEN`；既有未遷移欄位掛上 `#[wire_len(legacy_unbounded)]` 並鎖入 `sanity.py` 只能變短清單，並以 `IS_FULLY_BOUNDED` 傳遞斷言阻止新訊息間接嵌入舊無界 struct。
2. **規則 2（送訊結果不可丟棄）**：在 5 個邊界 crate（`browser`、`renderer`、`compositor`、`viz`、`protocol`）採 per-crate `#![warn(clippy::let_underscore_must_use)]`（測試放行），既有 217 處 `.send()` 貼上帶理由的 `#[expect]`，非 send 48 處順手清理或標理由，並由 `sanity.py` 禁 `#[allow]` 且鎖定舊債標記只減不增。
3. **規則 4（壞訊息兩邊都檢查）**：為 `crates/browser/src/bad_message.rs` 的 `BadMessageReason` 加上編譯期窮舉 `sender_guard()` 登記表，新增任何理由漏填即編不過；既有 `LegacyPending` 集合由測試鎖定只能減少。
4. **無界佇列、跨行程通道與 panic lint**：在 `sanity.py` 鎖定 `BROWSER_SIDE` 現有無界 channel 與跨行程通道建立位置（只能變短清單）；為 `crates/protocol` 其餘 15 個模組、`crates/ipc` 與 `crates/shell` 解析輸入的 4 個檔案（`automation_session.rs`、`devtools_pipe_handler.rs`、`automation_cookies.rs`、`devtools_http_handler.rs`）補齊 5 項 panic lint。
5. **規範文件與精簡標註**：將五個性質與九條規則寫進 `docs/architecture.md` 的「Process 的邊界」、新增 `protocol` README 並併入既有的 process 邊界相關 skill；以精簡結構化標註與工具產出總覽於 `crates/protocol/`（不回寫已凍結的 RFC）。

## 動機

現況（2026-12-13，詳見 [RFC 0203 的 details.md](../0203-process-boundary-roadmap/details.md)）：

- `crates/protocol` 展開後 249 列訊息裡有 106 列帶型別上沒有上限的欄位（`String`、`Vec`、`BigBuffer` 等）；目前 [scripts/sanity.py](../../scripts/sanity.py) 的 `boundary` 只擋裸 `Vec<u8>`，新增一個無上限 `String` 或組合超過 128 MiB 的多個 `BigBuffer` 都不會讓編譯或檢查失敗。
- 跨邊界送訊的回傳值幾乎全被忽略：在 `browser`、`renderer`、`compositor`、`viz`、`protocol` 五個邊界 crate 實測 `-W clippy::let_underscore_must_use`，共有 265 處觸發，其中 217 處（82%）正是 `.send()` 類呼叫，非 send 僅 48 處；另 Browser 側尚有 5 個底層已吞錯回傳 `()` 的高層 wrapper（涵蓋約 84 處呼叫，於 A1 改回傳 `Result` 後會自動由同一個 clippy lint 全面接管）。
- `crates/browser/src/bad_message.rs` 有 48 種 `BadMessageReason`，沒有統一清單追蹤哪些已由送端先檢查、哪些有「守規矩的頁面碰不到」的測試。
- `BROWSER_SIDE` crates 中有多處無上限 channel（`crossbeam_channel::unbounded`、`tokio::sync::mpsc::unbounded_channel`、`std::sync::mpsc::channel`），新增無界佇列或新跨行程通道沒有靜態檢查擋住。
- 不可信輸入的 5 項 panic lint（`unwrap_used`、`expect_used`、`indexing_slicing`、`panic`、`unreachable`）目前在 `crates/protocol` 只覆蓋 4 個模組（其餘 15 個模組未開），`crates/ipc` 與 `crates/shell` 亦未開啟。

**目標**

1. 本 RFC 落地後，任何新加或修改的跨行程訊息若引入裸 `String`／`Vec`／未加界 `BigBuffer`、組合超逾 `MAX_PAYLOAD_LEN`、或偷嵌未遷移 struct，直接**編譯失敗**或過不了 `sanity.py`。
2. 5 個邊界 crate 中任何新加的 `let _ = ...send(...)` 直接觸發 `clippy::let_underscore_must_use` 失敗，且 `#[allow]` 與新增舊債 `#[expect]` 會被 `sanity.py` 擋下。
3. 新增任何 `BadMessageReason` 變體都必須在編譯期登記送端防護與測試，漏填即無法編譯。
4. 新增未登記的 `BROWSER_SIDE` 無界 channel 或跨行程通道入口過不了 `sanity.py`；`crates/protocol` 全 crate、`crates/ipc` 與 `crates/shell` 的 4 個輸入解析檔案皆受 5 項 panic lint 保護。
5. **不一次改完既有 249 列訊息與既有執行期行為**：既有違規全數進入只能變短的清單，交由後續 A／B／C／E 軌道各份子 RFC 逐一清零，避免改動過廣造成並行衝突。

**不在範圍內**（依 [RFC 0203 的已決定的事項](../0203-process-boundary-roadmap/README.md) 第 10、11 條）

- 不修改既有訊息的實際執行期行為（`send_over` 吞掉 `SendError::Refused`、資源改走 data pipe、加上 URL／history 上限、補齊 A4 的 48 項送端檢查等均屬後續 A／B 軌道）。
- 不在本 RFC 建立尚無消費者的空型別架子：等回答的請求型別與每個 renderer 的預算表（純 Rust `checked_*` + RAII，不用 Verus）移至 A1；規則 8／9 的授權包裝型別移至 E1／E3。
- 不開全 workspace 的 `clippy::let_underscore_must_use`（僅開於 5 個邊界 crate）。
- 不修改 `rfcs/0203-process-boundary-roadmap/inventory.md` 或回寫已凍結 RFC。

**要解決的 `docs/limitations.md` 項目**：無（本 RFC 建立檢查防線與基礎型別，不直接消除使用者可見限制；限制由後續 A／B／C／E 子 RFC 逐一刪改）。

## 設計概要

對之後修改 `crates/protocol`、`crates/browser`、`crates/renderer`、`crates/compositor`、`crates/viz`、`crates/ipc` 的開發者：

1. **新增跨行程訊息或欄位**：
   - 在 `crates/protocol` 定義訊息時須加上 `#[derive(MaxWireLen)]`（頂層訊息 enum 加上 `#[wire_len(check_message_limit)]`）。
   - 字串、陣列、位元組一律改用 `BoundedString<N>`、`BoundedVec<T, N>`、`BoundedBigBuffer<N>`、`BoundedRelayBuffer<N>`；若為遞迴或跨欄位聯合預算結構，使用 `BoundedWire<T, MAX>`（中小型／遞迴）或經審計並附最壞實測的手寫 `impl MaxWireLen`（需零複製進 region 的熱路徑如 `CompositorFrame`）。
   - 直接寫 `String`、`Vec<T>`、未加界 `BigBuffer`，或同一 variant 欄位最壞線材長度相加超過 128 MiB（扣除 `Routed`／`ToSink` 封套）時，**編譯直接報錯**。
2. **呼叫跨邊界送訊**：
   - 忘記接 `Result` 由 `#[must_use]` 擋下；在 5 個邊界 crate 中寫 `let _ = ...send(...)` 由 `clippy::let_underscore_must_use` 擋下；`sanity.py` 禁止 `#[allow]` 並鎖定舊債 `#[expect]` 數量只減不增。
3. **新增 `BadMessageReason`**：
   - 在 `crates/browser/src/bad_message.rs` 補齊 `BadMessageReason::sender_guard()` 對應分支，指出送端檢查位置與測試，或明確標註 `CompromisedOnly`；漏填直接編不過。
4. **新增 Browser 側背景佇列或跨行程通道**：
   - 預設必須使用有界佇列（例如 `crossbeam_channel::bounded`、`tokio::sync::mpsc::channel`）；新增未登記的無界 channel 或新跨行程通道入口會被 `sanity.py` 拒絕。
5. **查閱規範**：
   - `docs/architecture.md` 的「Process 的邊界」寫明五個性質與九條規則；`protocol` 的 README 寫明有界型別與 `MaxWireLen` 用法；`.claude/skills/` 列出對應檢查指令。

## 詳細設計

### 1. 規則 1：`MaxWireLen` 編譯期大小檢查與雙軌有界型別（決定 `1A`、`2A`）

#### 編碼模型與原型驗證結論

`crates/ipc/src/codec.rs` 使用 `postcard 1.1.3` 並對位元組串（`BigBuffer`／`RelayBuffer`／`SharedBuffer`）外包一層 `enum BigBuffer { Inline(bytes), Region(u32, u32) }`，對 `ipc::data_pipe::Consumer` 與 `ipc::ReadOnlyFile` 編為 `u32` 編號。由於 region 池滿或大於 64 MiB 時會退回 `Inline`，一則訊息的最壞線材長度即為 `NoRegions` 下的最大編碼位元組數。

2026-12-13 已以獨立原型（`postcard 1.1.3` + proc-macro derive）實測驗證：

- 所有 primitive（`()`、`bool`、`u8`..`u128`、`i8`..`i128`、`usize`、`isize`、`f32`、`f64`、`char` = 5 B）、`std::time::Duration` (15 B)、`std::net::SocketAddr` (20 B)、`Option`、`Result`、`[T; N]`、`BoundedString<N>`、`BoundedVec<T, N>`、`BoundedBigBuffer<N>` 與真實 `crates/protocol/src/font.rs` 結構（`FaceStyle` = 6 B、`FontFace` = 24 B、`FontFamilyFaces` = 6,404 B）的 `MAX_WIRE_LEN` 公式均與 `postcard` 實際最壞輸出精確吻合至每一個 byte。
- 算術全部在 `const fn` 內用 `checked_add`／`checked_mul`，溢位直接於編譯期 panic 阻擋，無法回繞繞過。
- 三類違規實測均於編譯期失敗：
  1. 同一 variant 內兩個 `BoundedBigBuffer<{ 64 << 20 }>` 加 `BoundedString<256>`（超逾 128 MiB）→ `error[E0080]`。
  2. 新增裸 `String` 欄位 → `error[E0277]: the trait bound String: MaxWireLen is not satisfied`。
  3. 新 variant 嵌入含 `legacy_unbounded` 的舊 struct 卻未標記 → `error[E0080]`（`IS_FULLY_BOUNDED` 傳遞檢查攔截）。
- 外部固定型別（`gfx::{Color, PointF, Vector2dF, Size, SizeF, RectF, RRectF, Transform}`、`site::ReferrerPolicy`、`ipc::{TimeTicks, ReadOnlyFile, data_pipe::Consumer}`、`Duration`、`SocketAddr`）皆可直接於 `crates/protocol` 為本地 trait `MaxWireLen` 實作（符合 orphan rule，不修改任何其他 crate 依賴），並由 `crates/protocol` 單元測試以真實 `ipc::codec::encode(..., NoRegions)` 驗證上界，對所有 `pub` 欄位 struct 並做解構檢查以免外部新增欄位時靜默過時。

#### 型別與巨集設計

- **proc-macro crate `protocol_macros`**（零新外部套件，複用 workspace 既有的 `syn 2`／`quote 1`／`proc-macro2 1`）：
  - 提供 `#[derive(MaxWireLen)]`，識別 `#[wire_len(check_message_limit)]`（對整個 struct 或 enum 的每個非 legacy variant 生成編譯期 `const _: () = assert!(... <= MAX_MESSAGE_WIRE_LEN)`，扣除 `Routed` 的 17 B 或 `ToSink` 封套）與 `#[wire_len(legacy_unbounded)]`。
  - 任何未標記 `legacy_unbounded` 的欄位皆必須實作 `MaxWireLen` **且** `IS_FULLY_BOUNDED == true`，防止舊無界 struct 經由內嵌偷渡進新訊息。
  - 既有 ~106 個無界欄位掛上 `#[wire_len(legacy_unbounded)]` 並鎖入 `sanity.py` 只能變短清單；等所有子 RFC 清零後整段刪除 `legacy_unbounded` 支援。
- **Track 1（獨立有界容器，採 `2A`）**：
  - `BoundedString<const MAX_BYTES: usize>`、`BoundedVec<T, const MAX_LEN: usize>`、`BoundedBigBuffer<const MAX_BYTES: usize>`、`BoundedRelayBuffer<const MAX_BYTES: usize>`。
  - 建構一律透過 `try_new(...) -> Result<Self, TooLong>`（超限建不出來，不提供靜默截短），強迫呼叫端依規範決定報錯或明確截短。
  - 反序列化先驗長度並將預配置容量夾到 `min(hint, MAX_LEN, 1024)` 防惡意長度 OOM。
  - 既有 `BigBuffer`／`RelayBuffer` 在 K1 保持簽章不動，列為舊債由後續 A／B 軌道子 RFC 逐一遷移。
- **Track 2（複合預算／遞迴型別）**：
  - **2a（預編碼封裝）**：`BoundedWire<T, const MAX_WIRE: usize>`，於建構時編碼並確認長度不超過 `MAX_WIRE`，適合遞迴或中小型複合型別（如 `WebDriverValue`）。
  - **2b（審計手寫 `impl MaxWireLen`）**：保留給必須維持零複製或進共享記憶體 region 的熱路徑複合結構（如 `CompositorFrame`、`TransferableMessage`、`PostData`），由 `sanity.py` 登記審計清單並要求對應單元測試驗證最壞編碼長度。

### 2. 規則 2：送訊結果不可丟棄（決定 `3A'`）

- 在 5 個跨邊界送訊 crate（`crates/browser/src/lib.rs`、`crates/renderer/src/lib.rs`、`crates/compositor/src/lib.rs`、`crates/viz/src/lib.rs`、`crates/protocol/src/lib.rs`）開啟：
  ```rust
  #![warn(clippy::let_underscore_must_use)]
  #![cfg_attr(test, allow(clippy::let_underscore_must_use, reason = "tests"))]
  ```
- 2026-12-13 實測這 5 個 crate 共 265 處觸發（`protocol` 0、`compositor` 9、`viz` 7、`browser` 66、`renderer` 183），其中 217 處（82%）為 `.send()` 類呼叫、非 send 僅 48 處（`thread.join()`、`OnceLock::set()`、`url.set_*`、`scheduler/tasks.post` 等）。
- 非 send 的 48 處在 K1 階段順手清理（明確 `.ok()`／`drop()` 或附合理理由之 `#[expect]`）；既有 217 處 `.send()` 標上明確標記舊債的 `#[expect(clippy::let_underscore_must_use, reason = "...")]`。
- `scripts/sanity.py` 沿用 `numerics` 既有的 `rust_attributes()` 檢查器，禁止在這 5 個 crate 非測試程式碼使用 `#[allow(clippy::let_underscore_must_use)]`，並將舊債 `#[expect]` 清單（按檔案計數）鎖成只能變短清單，不需另寫複雜的 Rust 送訊語法掃描器。
- Browser 側 5 個底層已吞錯回傳 `()` 的高層 wrapper（`RendererHandle::{send, send_process, send_input_event}`、`RenderProcessHost::{send_process, send_to_root}`，涵蓋約 84 處呼叫點）記於 A1 交接項，待 A1 改回傳 `Result` 後即自動由同一 clippy lint 全面接管。

### 3. 規則 4 與無界佇列／跨行程通道清單（決定 `4A`）

- **`BadMessageReason` 編譯期窮舉表**：在 `crates/browser/src/bad_message.rs` 為 48 種 `BadMessageReason` 新增 `pub const fn sender_guard(self) -> BadMessageGuard`（對 `self` 做完整 `match`，無 `_ =>` 萬用分支），分類為：
  - `SenderChecked { check: &'static str, test: &'static str }`（送端已先檢查並有「守規矩的頁面碰不到」測試）
  - `CompromisedOnly { note: &'static str }`（僅被攻破 renderer 碰得到）
  - `LegacyPending { note: &'static str }`（既有待 A4 逐一補完的項目）
  - 單元測試鎖定 `LegacyPending` 的確切集合只減不增（新變體不可直接塞進 `LegacyPending`），並確認每筆 `SenderChecked` 欄位非空。
- **無界 channel 與跨行程通道建立清單**：在 `scripts/sanity.py` 新增檢查，掃描 `BROWSER_SIDE` crates 中 `crossbeam_channel::unbounded`、`tokio::sync::mpsc::unbounded_channel`、`std::sync::mpsc::channel`，以及全 workspace 建立跨行程通道（`ipc::endpoint`／`ipc::platform`）的位置，將既有項目鎖定成只能變短清單（配 stale entry 失敗，與 `boundary` 風格一致）。

### 4. Panic lint 補齊、精簡訊息標註與文件規範（決定 `5A+`）

- **Panic lint（5 項：`unwrap_used`、`expect_used`、`indexing_slicing`、`panic`、`unreachable`，`#[cfg(test)]` 放行）**：
  - `crates/protocol/src/lib.rs`：升級為全 crate 開啟（清掉原有 4 處 `automation.rs`／`header_list.rs` 與少量索引，移除 `viz.rs`／`blob.rs`／`indexed_db.rs`／`prescan.rs` 重複設定）。
  - `crates/ipc/src/lib.rs`：全 crate 開啟（清掉 `data_pipe.rs` 2 處與少量索引；平台層若確有不可避免處寫帶理由 `#[expect]`）。
  - `crates/shell/src/`：在 `automation_session.rs`（12 處）、`devtools_pipe_handler.rs`（0 處）、`automation_cookies.rs`（0 處）與 `devtools_http_handler.rs`（5 處）共 4 個輸入解析檔案開啟。
- **精簡訊息標註與總覽**：
  - 大小由 `MaxWireLen` 型別機械表達，不為固定大小無狀態訊息重複貼 5 題樣板散文；僅對帶變長欄位、等待回答、Browser 留存或攜帶 `Consumer`／`ReadOnlyFile` 的非預設 variant 加單行 `/// @boundary` 標註，由 `scripts/sanity.py boundary` 核對無遺漏，並由 `scripts/protocol_overview.py`（`--check` 接入 CI）產出 `crates/protocol/MESSAGES.md`（不回寫已凍結的 `rfcs/0203-process-boundary-roadmap/`）。
- **規範文件與 skill**：
  - 更新 `docs/architecture.md` 的「Process 的邊界」（整合五個性質、九條規則與既有邊界規則為單一來源，不引用 RFC 編號）；
  - 新增 `protocol` 的 README（記錄 `MaxWireLen`、有界容器、雙軌複合預算、`sanity.py` 檢查與新增訊息步驟）；
  - 更新 `docs/testing.md` 與既有的 `.claude/skills/machopo-web-platform/SKILL.md`、`.claude/skills/machopo-soundness/SKILL.md`（不另建重疊的第 7 個 skill）。

### 測試

- **單元與編譯失敗測試**：
  - `crates/protocol` 驗證每個基本型別、外部型別（`gfx`、`site`、`ipc`、`std`）與有界容器透過真實 `ipc::codec::encode(..., NoRegions)` 的最壞編碼長度 `<= MAX_WIRE_LEN`；
  - 驗證 `BoundedString`、`BoundedVec`、`BoundedBigBuffer`、`BoundedRelayBuffer`、`BoundedWire` 的建構拒收、惡意超長反序列化拒收與不預配置過大記憶體；
  - `crates/protocol/src/bounded.rs` 的 6 個 rustdoc `compile_fail` doctest 驗證違規必編不過：裸 `String`／`Vec`／`BigBuffer` 未加界、單 variant 超逾 `MAX_MESSAGE_WIRE_LEN`、偷嵌 `legacy_unbounded` struct、以及 `#[serde(skip)]`（原本規劃使用 `trybuild`，實作時改採 rustdoc `compile_fail` doctest，零外部新依賴、不增加額外整合測試 binary，並隨 `cargo test -p protocol` 直接執行）；
  - `BadMessageReason::sender_guard()` 單元測試驗證 `LegacyPending` 集合不膨脹且每條 `SenderChecked` 的欄位非空。
- **`sanity.py` 單元測試**：比照 `scripts/sanity_numerics_test.py`，為新增的 `legacy_unbounded` 清單、`let_underscore_must_use` 舊債控管、無界 channel／通道建立清單與精簡標註檢查撰寫獨立 Python 單元測試並接入 `.github/workflows/ci.yml`。
- **Mutation test**：針對有界容器邊界條件、`MaxWireLen` 溢位與上界斷言、`BadMessageReason` 測試與 `sanity.py` 檢查規則執行 `python3 scripts/test.py mutate`。
- **全套檢查**：每個階段完成跑改動 crate 測試、clippy、fmt、`scripts/sanity.py` 全部子命令；整份 RFC 完成跑 `cargo test --workspace`。

### 分階段

分成三個可獨立驗證與審核的階段（每階段做完皆維持 `main` 行為與文件一致）：

1. **第 1 段（規則 1：`MaxWireLen`、雙軌有界型別與 `sanity.py` 無界清單）**：
   - 新增 `protocol_macros` 與 `protocol` 的有界型別模組，為 `crates/protocol` 全部跨行程訊息掛上 `#[derive(MaxWireLen)]`（既有無界欄位標記 `#[wire_len(legacy_unbounded)]`）。
   - 補齊實測上界測試、rustdoc `compile_fail` doctest 與 `sanity.py` 檢查（禁裸 `String`/`Vec`/未加界 `BigBuffer` 與禁新增 `legacy_unbounded`）。
2. **第 2 段（規則 2、規則 4、無界佇列清單與 Panic lint）**：
   - 在 5 個邊界 crate 開啟 `#![warn(clippy::let_underscore_must_use)]`（測試放行），清理 48 處非 send、為既有 217 處 `.send()` 貼帶理由 `#[expect]`，並於 `sanity.py` 禁 `#[allow]` 與鎖定舊債數量只減不增；
   - 落地 `BadMessageReason::sender_guard()` 編譯期窮舉表與測試；
   - 落地 `sanity.py` Browser 無界 channel 與跨行程通道建立清單及 Python 單元測試；
   - 補齊 `crates/protocol`、`crates/ipc` 與 `crates/shell` 4 個輸入解析檔案的 5 項 panic lint。
3. **第 3 段（精簡訊息標註、規範文件與收尾）**：
   - 落地精簡結構化訊息標註檢查與 `crates/protocol/` 總覽產生工具；
   - 更新 `docs/architecture.md` 的「Process 的邊界」、新增 `protocol` README、更新 `docs/testing.md`、`.claude/skills/` 與 `.github/workflows/ci.yml`。

## 缺點

- 新增一個內部 proc-macro crate（`protocol_macros`），增加約 150 行 proc-macro 維護面與少量增量編譯時間。
- K1 階段在 `crates/protocol` 會留下百餘處 `#[wire_len(legacy_unbounded)]`、在 5 個邊界 crate 會留下 ~217 處 `#[expect(clippy::let_underscore_must_use)]` 過渡標記，直到 A／B／C／E 軌道將它們全數遷完後才能移除。
- 規則 3（預算表）、規則 2 後半（等回答請求型別）與規則 8／9（授權包裝型別）延後至第一個實際使用者（A1、E1、E3），在那些 RFC 做完前，這幾條規則還沒有型別層面的強制守門。

## 理由和其他做法

- **為什麼不在 K1 一次把 106 個無界欄位改完**：會同時大改 `protocol`、`browser`、`renderer`、`net`、`viz` 的每一處呼叫端，風險過大且阻塞並行開發；改用 `legacy_unbounded` 只能變短清單能立刻擋住新違規，又能讓各子 RFC 各自收斂。
- **為什麼不在 K1 先做預算表、等回答請求與授權包裝型別**：沒有實際消費者時容易設計出不合手（甚至在跨 thread 或同步等待下無法使用）的空架子，違反「不留半成品 API 在 `main`」的原則。
- **為什麼規則 2 採 per-crate `clippy::let_underscore_must_use` 而不是 `sanity.py` 語法掃描**：2026-12-13 實測 5 個邊界 crate 合計 265 處觸發中有 82%（217 處）就是 `.send()`、非 send 雜訊僅 48 處；用編譯器型別檢查遠比在 Python 裡寫 Rust 送訊掃描器簡單、零漏報，且完全沿用既有 `numerics` 的 `#[expect]`＋禁 `#[allow]` 模式。
- **為什麼不用 Verus 驗證預算表**：見 [RFC 0203 的已決定的事項](../0203-process-boundary-roadmap/README.md) 第 11 條（預算表本身已移至 A1，以純 Rust `checked_*` + RAII 守衛取代）。

## 先例

- **Chromium**：透過 `.mojom` IDL 產生器與專門的 IPC 安全審查守住跨行程介面型別與規則；`bad_message::BadMessageReason` 集中列舉於 `content/browser/bad_message.h`，並在送端先檢查（例如標題 4,096 字、referrer 4,096 字）。machopo 沒有獨立 IDL 語言與專職安全審查團隊，因此將檢查下沉到 Rust 型別、`#[derive(MaxWireLen)]`、編譯期窮舉表與 `sanity.py`。
- **Firefox**：IPDL 定義訊息格式，但上限檢查多在 C++ 端實作，訊息總大小有 `kMaximumMessageSize = 256 MiB`，超限時送端 `MOZ_CRASH`。machopo 透過編譯期上界與建構期回傳 `Result` 避免送端當掉或靜默丟包。
- **machopo 既有機制**：沿用 `scripts/sanity.py` 已驗證有效的「白名單只能變短＋stale entry 失敗」模式（見 `boundary` 的 `STATICS_ALLOWED`、`PROTOCOL_BYTES_ALLOWED` 與 `numerics` 的 `#[expect]` 單元測試模式）。

## 已決定的事項

2026-12-13 確認：

1. **命名與編譯期大小檢查（`1A`）**：採用 `MaxWireLen`（`#[derive(MaxWireLen)]`、`const MAX_WIRE_LEN: usize`、`#[wire_len(...)]`），新增零外部新依賴的輕量 proc-macro crate `protocol_macros`，以雙軌制（獨立有界容器＋`BoundedWire<T, MAX>`／審計手寫 impl）加 `#[wire_len(legacy_unbounded)]` 與 `IS_FULLY_BOUNDED` 傳遞檢查守住全部跨行程訊息。不選 `1B`（無 proc-macro 手寫 impl）：136 個 struct + 77 個 enum 手寫易漏欄位且無法在全遷移前攔住多欄位加總超逾 128 MiB。
2. **有界容器超限行為（`2A`）**：`BoundedString<N>`、`BoundedVec<T, N>`、`BoundedBigBuffer<N>`、`BoundedRelayBuffer<N>` 採 `try_new` 建不出來（回 `TooLong`），不提供靜默截短；反序列化夾預配置容量防 OOM；既有 `BigBuffer`／`RelayBuffer` 在 K1 不動簽章，由後續子 RFC 遷移。不選 `2B`（自動截短）：易掩蓋規範要求丟例外或縮成 origin 的邏輯。
3. **規則 2 送訊結果檢查（`3A'`）**：在 5 個邊界 crate（`browser`、`renderer`、`compositor`、`viz`、`protocol`）採 per-crate `#![warn(clippy::let_underscore_must_use)]`（測試放行），既有 217 處 `.send()` 貼帶理由 `#[expect]`、48 處非 send 順手清理或標理由，`sanity.py` 沿用 `numerics` 模式禁 `#[allow]` 並鎖定舊債只減不增。不選 `3A`（Python 掃描 `let _ =`）：過於複雜且易有語法漏報；不選 `3B`（僅靠 `#[must_use]`）：無法防止刻意寫 `let _ =` 吞錯。
4. **規則 4 與佇列／通道清單（`4A`）**：於 `crates/browser/src/bad_message.rs` 實作編譯期窮舉 `BadMessageReason::sender_guard()` 登記表並以單元測試鎖定 `LegacyPending` 只減不增；於 `scripts/sanity.py` 鎖定 `BROWSER_SIDE` 無界 channel 與跨行程通道建立位置（只能變短清單）。不選 `4B`（Python 字典解析 enum）：不如 Rust 編譯期窮舉穩固。
5. **Panic lint、精簡標註與文件（`5A+`）**：補齊 `crates/protocol` 全 crate、`crates/ipc` 全 crate、以及 `crates/shell` 4 個輸入解析檔案（`automation_session.rs`、`devtools_pipe_handler.rs`、`automation_cookies.rs`、`devtools_http_handler.rs`）的 5 項 panic lint；僅對非固定／帶狀態訊息加精簡標註並於 `crates/protocol/` 產總覽（不回寫已凍結 RFC）；規範更新至 `docs/architecture.md`、`protocol` README 並併入既有 skill。不選 `5B`（238 種全貼 5 題散文＋新建第 7 個 skill）：訊噪比低且易腐化重疊。

## 待決定

無。

## 之後的可能

- 當 A／B／C／E 軌道將所有 `#[wire_len(legacy_unbounded)]` 清零後，刪除 `protocol_macros` 中對 `legacy_unbounded` 的支援，使整個 `crates/protocol` 成為 100% 無例外的編譯期有界訊息集。
- 當 A1／C2 將 `let_underscore_must_use` 舊債與無界佇列清單清零後，保留零例外規則持續防回歸。
- 視需求將 `crates/renderer/src/child_process.rs` 的 `ChildInit`（通道建立後第一則訊息）納入 `MaxWireLen` 編譯期大小檢查。
