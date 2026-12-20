# protocol

對應 Chromium 的 `.mojom` 與 `browser_protocol.pdl`：定義 Browser、Renderer 與 Viz 之間跨越 process 邊界的所有訊息型別，以及共用的線材協議工具（`prescan`、`header_list`、`automation`、`webdriver` 等）。

全 crate 開啟不可信輸入 panic lint（規則見 `crates/base/README.md`）與 `clippy::let_underscore_must_use`（不得靜默丟棄送訊結果）。跨行程訊息總覽由工具自動產出於 `crates/protocol/MESSAGES.md`。

## 大小有界：`MaxWireLen` 與雙軌有界型別

`ipc::codec` 使用 `postcard` 序列化，位元組資料（`BigBuffer`／`RelayBuffer`）在共用記憶體 region 池滿或超過上限時會退回 inline 編碼（renderer 之間由 Browser 轉手的 `RelayBuffer` 例外：renderer 送的留在它那裡、訊息帶 getter，Browser 轉送的排進 pender，見 `crates/ipc/README.md`）。一則跨行程訊息的最壞線材長度，就是 `NoRegions` 下的最大編碼位元組數，扣除控制通道的路由封套（`ROUTED_ENVELOPE_MAX_LEN`）後不得超過 `MAX_MESSAGE_WIRE_LEN`（`ipc::core::frame::MAX_PAYLOAD_LEN - ROUTED_ENVELOPE_MAX_LEN`）。

### `#[derive(MaxWireLen)]`

`crates/protocol_macros` 提供 `#[derive(MaxWireLen)]`（核心型別與常數在 `crates/protocol/src/bounded.rs`）：

- 所有跨行程訊息 struct／enum 一律加上 `#[derive(MaxWireLen)]`；頂層訊息 enum 另外加上 `#[wire_len(check_message_limit)]`，對每個非 legacy variant 產生編譯期 `const` 斷言驗證其最壞線材長度 `<= MAX_MESSAGE_WIRE_LEN`。
- 編譯期算術一律使用 `const fn` 的 `checked_add`／`checked_mul`，溢位直接編譯失敗。
- 每個未標記 `#[wire_len(legacy_unbounded)]` 的欄位皆必須實作 `MaxWireLen` **且** `IS_FULLY_BOUNDED == true`；只要新訊息間接嵌入任何仍含未遷移無界欄位的舊 struct，就會於編譯期失敗。
- `#[wire_len(legacy_unbounded)]` 僅保留給尚未遷移的既有欄位，由 `scripts/sanity.py boundary` 鎖定為只能變短清單，禁止在任何地方新增。

### 軌道 1：獨立有界容器

一般字串、陣列與位元組欄位一律使用 `crates/protocol/src/bounded.rs` 的有界容器（不直接放裸 `String`、`Vec<T>` 或未加界的 `BigBuffer`／`RelayBuffer`）：

| 型別 | 用途 | 上限單位 |
| --- | --- | --- |
| `BoundedString<MAX_BYTES>` | 有上限 UTF-8 字串 | UTF-8 位元組數 |
| `BoundedVec<T, MAX_LEN>` | 有上限元素列表（`T: MaxWireLen`） | 元素個數 |
| `BoundedBigBuffer<MAX_BYTES>` | 經共用記憶體／inline 傳送的有上限位元組 | 位元組數 |
| `BoundedRelayBuffer<MAX_BYTES>` | Browser 轉手、不檢視內容的有上限位元組 | 位元組數 |
| `BoundedSharedBuffer<MAX_BYTES>` | 收的一端直接從共用記憶體讀的有上限位元組，放不進共用記憶體時在訊息裡（GPU process 的 `CreateSharedImage`） | 位元組數 |

- 只走共用記憶體的位元組用 `RegionBuffer`（`ipc::shared_buffer`）：線上只有 region 的編號和長度（最多 11 位元組），位元組不進訊息（送的一端拒絕放進去，收的一端解到放在訊息裡的是壞訊息），所以沒有上限參數；內容的長度由訊息自己檢查（`CreateSharedImage` 最多一塊 tile）。
- 建構一律使用 `try_new(...) -> Result<Self, TooLong>`：超過上限就建不出來，不提供靜默截短，強迫呼叫端依規範報錯、丟例外或明確截短。
- 反序列化時先驗證長度不超過上限，並將預配置容量夾到 `min(hint, MAX_LEN, 1024)`，避免惡意對端宣告極大長度造成記憶體耗盡。

### 軌道 2：複合預算與遞迴型別

當上限不在單一欄位、而在跨欄位總和或遞迴深度時，依路徑性質二選一：

1. **`BoundedWire<T, MAX_WIRE>`（預編碼封裝）**：於建構時以 `postcard` 編碼並確認位元組數不超過 `MAX_WIRE`，反序列化時同樣檢查上限與巢狀深度。適合遞迴結構或中小型複合資料。
2. **經審計的手寫 `impl MaxWireLen`**：僅保留給上限由收的一方的檢查定、而且是幾個欄位合起來算的複合結構：每個畫面都送、不能先編碼一次的熱路徑（`viz::CompositorFrame`：quad 和 shared quad state 不論在哪個 render pass 一起算，各個個數由 `CompositorFrameSinkMsg::check` 查，上限是個數乘上各自的大小，每個 pass 除了 quad 以外的部分照最多的 pass 數算），Viz 告訴 Browser 的 hit test（`viz::AggregatedHitTestRegions`：region 的個數由建構和讀的時候查，上限是個數乘上一個 region 的大小），和 renderer 之間的訊息（`renderer::CloneableMessage`、`TransferableMessage`：放在訊息裡的位元組合計 `MAX_MESSAGE_INLINE_BYTES`、物件合計 `MAX_MESSAGE_OBJECTS`，由 `check` 查；大的內容只算它在訊息裡的名字）；須登記於 `scripts/sanity.py` 的 `PROTOCOL_MANUAL_MAX_WIRE_LEN` 審計清單，並撰寫以真實 `ipc::codec::encode(..., NoRegions)` 驗證最壞線材長度的單元測試（每個個數放到上限、每個元素最長，編碼後的長度等於算出來的上限，struct literal 寫出每個欄位，新的欄位不算進去就編譯不過）。
3. **多段位元組接成一塊、各段只帶長度**：多段位元組的合計有上限時（`network::RequestBody`：上傳的 body 放在訊息裡的合計最多 64 KiB），把它們接成一塊 `BoundedBigBuffer`，各段只帶自己的長度，解碼時（`#[serde(try_from)]`）檢查各段的長度加起來正好是那一塊，不然解不出來。derive 出來的上限就是那一塊加上段數乘一段的上限，不是段數乘一塊。

## 精簡邊界標註與 `MESSAGES.md`

頂層訊息 enum 的每個 variant 分成兩類：

- **固定大小且無狀態的預設 variant**：由 `MaxWireLen` 型別本身完整表達，不需重複貼樣板註解。
- **非預設 variant**（含變長欄位、攜帶 `request_id` 等待回答、或攜帶 `ipc::data_pipe::Consumer`／`ipc::file::ReadOnlyFile`）：必須在 variant 上方附單行結構化標註：

```rust
/// @boundary size=bounded(N) or legacy(...); reply=...; retain=...; auth=...
```

執行 `python3 scripts/protocol_overview.py` 會從所有頂層訊息 enum 產出 `crates/protocol/MESSAGES.md`；`python3 scripts/protocol_overview.py --check` 驗證總覽與原始碼同步（由 CI 執行）。

## 請求和回答：`request`

等回答的訊息（帶 `request_id` 的）每一個都有結果，不會讓等的一方永遠等：

- **回答的一方**用 `Responder`（記著請求的編號和路由）回答。`respond` 消耗它；回答被通道拒絕時改送 `RequestFailed { reason: ReplyRefused }`，沒回答就被丟掉時它的 `Drop` 送 `RequestFailed { reason: Dropped }`，對方不在時什麼都不送。回答沒送到時要撤回什麼的（打開的 storage area、建好的分頁）用 `try_respond` 看送的結果。回答之前的部分（載入的轉址、回應的 head、`WebSocket` 的 `Closed` 之前的事件）用 `send_part` 送，它交回 `Responder`；被拒時和回答被拒一樣送 `RequestFailed`、之後不再送。等的一方不再等（取消、載入的 client 不在、`WebSocket` 被 abort、renderer 自己關掉的選單），或回答走了別的路（導覽在別的 renderer commit，commit 帶著編號）時用 `forget`：什麼都不送。回答的是另一條 thread 上的服務時（字型 thread、IndexedDB 的引擎），`Responder` 跟著請求交過去，放在那個請求的那一筆，直到回答、`forget` 或跟著那一筆被丟掉。`RequestFailed` 是固定大小的，通道不會因為大小拒絕它。`ReplyWay`（回答和失敗怎麼送，路由是什麼）不只給通道用：shell 的 automation 的 client 命令也是 `Responder`（路由是命令的 id 和 session），沒回答就被丟掉時 client 收到錯誤。
- **等的一方是 renderer**：編號來自整個 renderer 一個的計數（`RequestIds`，renderer 的 `MainThreadScheduler::next_request_id`），送之前在那一種請求的表裡登記（同步呼叫的在 scheduler；非同步的在等它的 thread 上，每一種自己的表），收到 `RequestFailed` 時那條 thread 依序問每一種的表，做出那一種原本的失敗訊息。新增一種非同步的請求時，它的表要回答「這個編號是不是我的」並加進那條 thread 問的順序（main thread 的 `RenderThread::request_failure`，worker 的 `run_worker_loop`）。renderer 的同步呼叫的訊息列在 `RendererHostMsg::sync_request_id`，`sanity.py boundary` 核對它和 `@boundary` 標了 `(sync)` 回答的一致；新增同步呼叫時兩邊都要加。
- **等的一方是 Browser**：送給一個 renderer 的請求的編號來自那個 renderer 一個的計數（`RenderProcessHost` 建的 `RequestIds`，UI thread、IO thread、port router 和 IndexedDB 共用），送之前在那一種的表裡用 (renderer, 編號) 登記，送的結果不是 `Ok` 就當場照失敗處理。renderer 收到請求時做一個 `Responder`（`BrowserSender` 實作 `ReplyWay`，路由是 `RequestOwner`），失敗時送 `RendererHostMsg::RequestFailed { id, owner, reason }`：IO thread 照 `owner` 交給 port router 或 IndexedDB，`Ui` 的轉給 UI thread，問每一個分頁和 shared worker 服務。新增一種 Browser 的請求時，選它的 `owner`，它的表用 (renderer, 編號) 回答「是不是我的」，別的 renderer 的編號找不到就丟掉。renderer 不在時 `RendererGone` 送給每一個分頁和 shared worker 服務（Browser 放掉一個 renderer 時也補送一個），每一張表丟掉那個 renderer 的：一個分頁可能在等一個它沒有 frame 在上面的 renderer（那個 renderer 開始的導覽）。
- **模型**：`request.rs` 和 `base` 的 `sequence_manager/sync_replies.rs` 由 `tla/Requests.tla` 描述（`tla/check.py` 用 TLC 檢查不變式成立、每一部分拿掉都找得到反例；兩個方向都是它：等的一方有幾張表，失敗交給它那一種的表，通道結束時告訴每一張表）。模型的開頭記著這兩個檔案的 SHA-256：改了其中一個，看過模型（要改就改、跑 `python3 scripts/test.py tla --crate protocol`）之後用 `python3 scripts/sanity.py tla --update` 更新。
- **子資源的 body 的模型**：`tla/Bodies.tla` 描述要整個 body 的載入：Browser 送回應的開頭和 data pipe、寫 pipe、之後送結束（沒有回應的整個放在回答裡）；renderer 的 IO thread 收齊，pipe 的結尾和好的結束都到了才交出去，失敗或超過上限時放掉 pipe；已經送出開頭的載入被取消時送失敗。檢查等的一方只拿到一次、拿到的是全部的 body，IO thread 留的不超過上限，沒有東西在等不會來的。開頭記著它描述的 renderer 的 `body_collector.rs` 的 SHA-256，規則和上一條一樣（Browser 的回答一方在 `render_process_host.rs`，那個檔案常為別的事改，不記，由它的測試守）。
- **跨 process 的 `MessagePort` 的模型**：`tla/Ports.tla` 描述 Browser 的 `port_router.rs` 和 renderer 的 `port_bridge.rs`：一端跟著另一條 pipe 的訊息或 window 的 `postMessage` 去另一個 renderer（帶著它的訊息送出去了才算到了，送不出去的關掉、告訴另一端），交還（`ReleasePort`、`PortReleased`、`PortReleaseDone`），關閉，renderer 結束，關掉的那一端在每個被告知的 renderer 退休、等 ack；經過 pipe 的每則訊息有身分，帶著 router 要放一次的內容（region 的或把手的；在訊息裡的一樣，只是沒有東西要放）。檢查安靜下來時 pipe 的兩端不是接著就是都關了、router 不送訊息給告知過關了的那一端、照規則走的 renderer 不被當成壞訊息、退休的都回收；router 拿著的內容不重複、放不超過拿的次數，安靜下來時只留著還排在活著的那一端上的；每一端收到的照送的順序、不重複，pipe 完整時一則不漏（通道拒絕的那一則除外）。開頭記著兩個檔案的 SHA-256，規則同上。
- **renderer 之間的大內容的模型**：`tla/Fanout.tla` 描述 Browser 的 `relay_contents.rs` 和 renderer 的 `relay_collector.rs`：一個 renderer 送給幾個 renderer 的訊息，內容 Browser 沒有 region 放、留在送的一方（把手），訊息照送、內容之後由 Browser 拉（送的一方的通道同時拉的有上限，每一對同時拉的也有），pipe 讀完了才放掉把手；一個接收端卡住不讀；送的一方被要求結束時等它的把手放完，等不到就走，Browser 把還沒拉的當成沒有內容、拉到一半的變短；接收端照順序交出，內容沒到的是 `messageerror`。檢查拉的不超過兩個上限、把手只放一次且不在拉的時候放、送的時候不等、照順序交出、只有送的一方沒等完就走時才有 `messageerror`、沒卡住的接收端都拿到全部。開頭記著兩個檔案的 SHA-256，規則同上（送的一方結束的部分在 `child_process.rs` 和 `render_process_host.rs`，不記，由它們的測試守）。

## 退休集合與 epoch ack barrier：`retirement`

當 Browser 撤銷某個交給 renderer 的識別碼（frame token、local root、WebSocket id、`MessagePort` id、Viz 嵌入與 `FrameSinkId` 授權）時，在途訊息可能仍在單條 FIFO 通道上與撤銷通知交錯；`crates/protocol/src/retirement.rs` 提供共用的 `RetiredSet<K, V>` 原語避免誤殺正常 renderer，同時防止表無限成長或被惡意灌爆：

- **確定性回收（epoch ack barrier）**：每次撤銷配發嚴格單調遞增的 `retire_epoch: u64`（帶在撤銷訊息上）；renderer 依 FIFO 順序處理完該撤銷後合併回送 ack（Frame 與退場的 local root sink（Viz 的 `SinkGrants`）走 `RendererHostMsg::AckFrameLifecycleEpoch`［其中 `DestroyLocalRoot` 先經 Compositor `Shutdown` 後之 FIFO 屏障］、WebSocket 走 `WebSocketHostRequest::AckEpoch` 與 `WorkerDone`、`MessagePort` 經跨主執行緒與全活躍 worker 屏障後走 `RendererHostMsg::AckPortEpoch` 並循 IO→UI FIFO 回收、Viz 的嵌入授權搭便車於 `CompositorFrameMetadata.embed_epoch`），Browser（Viz 的授權由 Viz）據此回收 `<= acked_epoch` 的所有舊條目。偽造大於 `current_epoch` 的 ack 一律回傳 `InvalidAck` 並當成壞訊息終止該 renderer。
- **硬性上限**：每個 renderer 的每個子系統受 `MAX_RETIRED_ENTRIES`（65,536）約束；超限時 `try_retire` 回傳 `Err(RetiredOverflow)`，由 Browser 終止卡住或惡意不回 ack 的 renderer，不靜默淘汰仍在途的合法識別碼。
- **模型**：`tla/Retirement.tla`（記 `crates/protocol/src/retirement.rs` 的 SHA-256）驗證 FIFO 通道下「在途合法訊息永不誤殺（`NoFalseBadMessage`）」、「收 ack 後回收且偽造／過期識別碼必拒（`ForgedAlwaysRejected`）」與有界性；`tla/Frames.tla`（記 `crates/browser/src/frame_lifecycle.rs` 的 SHA-256）驗證跨行程換頁、子樹移除與 `Speculative` 視窗下的三種 Frame 交錯不變式。修改對應原始檔後規則同 `Requests.tla`（跑 `python3 scripts/test.py tla --crate protocol` 並以 `python3 scripts/sanity.py tla --update` 更新雜湊）。

## 宣稱包裝：`Unverified<T>`

`crates/protocol/src/unverified.rs` 定義零開銷透明包裝 `#[repr(transparent)] #[serde(transparent)] pub struct Unverified<T>(T)`，用於所有由 renderer 自報、必須由 Browser 對照權威狀態檢查或限界的欄位（如 `ChangeStorage.url`、出站請求 `referrer`、`ShowPopupMenu` 選單、`TextInputState.caret_rect`、`HitTestResult::Remote.point`、`ScrollRectToVisibleInParent.rect` 與 `RouteMessageEvent.source_origin`）：

- 實作 `MaxWireLen`（直接轉傳 `T::MAX_WIRE_LEN` 與 `T::IS_FULLY_BOUNDED`），線材格式與執行期零成本。
- 送端透過 `Unverified::new(value)` 包裝；**刻意不實作** `Deref`、`AsRef` 與裸 `into_inner`，避免 Browser 端未經驗證就誤讀內部值。
- Browser 收端僅能透過明確命名的 `verify_with`／`verify_ref`（集中於 `crates/browser/src/renderer_claim.rs`）完成來源核對或視口 clamp 後才取出可信值。

## 新增或修改跨行程訊息的步驟

1. **定義型別**：加上 `#[derive(MaxWireLen)]`（頂層訊息 enum 須帶 `#[wire_len(check_message_limit)]`），所有變長欄位改用有界容器或 `BoundedWire<T, MAX>`，不引入裸 `String`、`Vec<T>`、`Vec<u8>` 或新增 `#[wire_len(legacy_unbounded)]`。大小由頁面或伺服器決定的大內容改走 `ipc::data_pipe::Consumer` 或專用通道，不塞進單一訊息；renderer 送給 Browser、Browser 要的時候才讀的（上傳的 body、`blob:` 網址的 blob）走 `ipc::getter::Getter`，位元組留在 renderer。
2. **補上標註與總覽**：若 variant 為非預設訊息，補上 `/// @boundary` 標註並執行 `python3 scripts/protocol_overview.py` 更新 `crates/protocol/MESSAGES.md`。
3. **兩端檢查與送訊處理**：收端檢查的上限須在送端先檢查；若新增 `BadMessageReason`，於 `crates/browser/src/bad_message.rs` 的 `BadMessageReason::sender_guard()` 補齊對應分支（漏填即編不過）。五個邊界 crate（`browser`、`renderer`、`compositor`、`viz`、`protocol`）不得以 `let _ =` 丟棄送訊結果。
4. **執行檢查**：

```sh
cargo test -p protocol_macros -p protocol
python3 scripts/sanity.py boundary
python3 scripts/protocol_overview.py --check
```

## 測試

- `crates/protocol/src/bounded.rs` 的單元測試：對所有基本型別、外部固定型別（`gfx`、`site`、`ipc`、`std`）與有界容器以真實 `ipc::codec::encode(..., NoRegions)` 核對最壞編碼長度 `<= MAX_WIRE_LEN`；驗證建構精確邊界、拒收超長輸入、惡意長度反序列化不預配置過大記憶體與 `BoundedWire` 深度／長度上限。
- `MaxWireLen` 與 `Unverified<T>` 的 `compile_fail` doctest（隨 `cargo test -p protocol` 執行）：驗證裸 `String`／`Vec` 未加界、單一 variant 總長超逾 `MAX_MESSAGE_WIRE_LEN`、新訊息偷嵌未遷移 `legacy_unbounded` struct，以及對 `Unverified<T>` 呼叫 `Deref`／未驗證解包皆於編譯期失敗。
- `crates/protocol/tests/it/boundary.rs`：確認所有跨邊界訊息滿足 `Serialize + DeserializeOwned + MaxWireLen + Send + 'static` 且路由封套預算足夠。
- `crates/protocol/src/request.rs` 的單元測試：`Responder` 回答一次、丟掉時送失敗、被拒時改送失敗、對方不在時不再送、部分在回答之前、被拒的部分讓請求失敗、`forget` 之後不送、`SendError` 對到哪一種失敗、編號從 1 開始。
- `crates/protocol/src/retirement.rs` 的單元測試：驗證 `RetiredSet` 單調 epoch、批次同 epoch 撤銷、`ack`／`ack_up_to` 回收、偽造未來 epoch 觸發 `InvalidAck` 與 `MAX_RETIRED_ENTRIES` 溢位觸發 `RetiredOverflow`。
- `python3 scripts/test.py tla --crate protocol`：請求、子資源 body、退休集合與 Frame 生命週期的 TLA+ 模型（`Requests`、`Bodies`、`Retirement`、`Frames`；本機跑，CI 不跑）。
- `python3 scripts/sanity_boundary_test.py`：針對 `scripts/sanity.py boundary` 的各項檢查（`MaxWireLen`、`legacy_unbounded`、`let_underscore_must_use`、無界 channel、跨行程通道、`BadMessageGuard::LegacyPending` 與 `@boundary` 標註）的獨立單元測試。
