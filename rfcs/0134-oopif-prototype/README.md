# RFC 0134：OOPIF 畫面嵌合原型（不合併）

- 開始日期：2026-11-29
- 狀態：✅ 已完成：2026-11-29（實驗原型；程式碼只留在 `0134` 分支上、不 merge 回 `main`，實測數據與修正後的 O1–O5 規模已寫入這份文件與 `details.md`）
- 細節：`details.md`（現況盤點、Chromium 對照、8 項實測數據、O2 拆段清單與 O1–O5 修正規模）

RFC 0122 路線圖的 P。

## 摘要

M4（OOPIF）在 RFC 0122 的路線圖裡合計估計約 4 到 6（其中 O2「子 frame 的畫面」與 O3「input 和 hit test」各估 XL，不確定性最大）。在正式動工 O1–O5 之前，先做一個**不合併回 `main`** 的實驗原型：讓第二個 renderer process 畫出一個跨網站的 `<iframe>`，把它的 Viz surface 嵌進父頁面的畫面裡，不管 input 和 script。

透過真的走完 `paint` → `compositor` → IPC → `ChannelHost` → `Viz` → `WgpuRenderer` 的跨 process 合成鏈路，並跑完一組邊界實驗矩陣（捲動、z-order 遮擋、透明背景、resize 同步、CSS transform／opacity／filter／clip-path／雙層圓角、子 process 崩潰、惡意嵌入防護、第二個 process 的啟動延遲與記憶體成本），把 O2 的實際難度與盲點量化出來，修正 O1–O5 的規模與切分方式。

## 動機

**盤點現況後的發現**（詳見 `details.md`）：

- **好消息（Viz 已有地基）**：`crates/viz/src/surface_aggregator.rs` 的 `SurfaceAggregator::copy_frame` 已經支援遞迴展開 `Material::Surface`、循環偵測、依 `(FrameSinkId, ResourceId)` 重編 resource id，也會把每一層的 embedded sink 收集進 `AggregatedFrame::embedded`；`BeginFrameSource` 也已經是每個 `FrameSinkId` 各自追蹤 `needs`/`pending`，不會因單一子 renderer 卡住而拖住父頁面。
- **真正卡住 O2 的結構性缺口**：
  1. **嵌入安全檢查尚未支援 renderer 嵌子 surface**：`crates/browser/src/render_process_host.rs` 的 `ChannelHost` 用 `msg.check(false)` 一律把 renderer 送出的 `Material::Surface` 當壞訊息；`LocalSurfaceId` 目前沒有 `embed_token`，也沒有 parent → child 的 `FrameSinkId` 階層授權表。
  2. **`compositor::SurfaceLayer` 尚未融入 `Layer` 與 `PropertyTrees`**：目前的 `SurfaceLayer` 是獨立於 `enum Layer` 之外的 `surface_layers: Vec<SurfaceLayer>`（只給 `BrowserView` 嵌分頁用），座標固定在 viewport 空間、不隨捲動移動、永遠畫在所有普通層之上。OOPIF 必須改為參與 paint order 與 `PropertyTrees` 的 foreign layer（類似 `<canvas>` 的 `Layer::Texture`）。
  3. **OOPIF 無法像 `<canvas>` 一樣退回軟體畫進父層 `PictureLayer`**：`crates/paint/src/layerize.rs` 的 `can_be_layer` 在遇到非平移 CSS `transform`（`rotate`／`scale`／`skew`）、`opacity < 1`、`filter`、`clip-path` 或多於一層 `border-radius` 時，會把 `<canvas>` 退回畫進父頁面的 CPU display list。跨網站 `<iframe>` 的像素不在父 renderer 裡，**永遠不可能退回**；而目前 `compositor::TransformNode` 只有平移、`DrawQuad`/`SharedQuadState` 沒有 `quad_to_target_transform`、`SurfaceAggregator` 與 `WgpuRenderer` 只有單一 `CompositorRenderPass`（無離屏 render pass 做 group opacity／filter／mask／雙層圓角）。
  4. **resize 同步與 `LocalSurfaceId` 比對缺席**：`SurfaceManager` 目前只以 `FrameSinkId` 存單一最新 frame、聚合時忽略 `surface_id.local_surface_id`，沒有 Chromium 的 `SurfaceRange`（primary + fallback）與 deadline 機制。
  5. **子 renderer 作為 subframe 的假設差距**：目前每個 renderer 預設自己是 main frame（最底層 `PictureLayer` 固定 `contents_opaque: true` 配 `Color::WHITE`、會蓋掉透明 iframe 應透出的父頁面背景；沒有 `viewport_intersection` 裁切，超高 iframe 會撐爆子 renderer 的 tile 預算；headless 截圖／reftest 也只等單一 renderer 的 `VisualStateReady`）。

**目標**

- 在 `0134` 分支上以最小改動（規模 S）跑通真實多 process 的跨網站 `<iframe>` 畫面合成（支援 headless 截圖與視窗兩層嵌套 `Browser → Parent → Child`）。
- 實測 8 類場景（基本嵌合、捲動與裁切、paint order／z-order、透明背景、resize 同步、CSS 效果邊界失敗清單、子 process crash 與未授權嵌入攔截、額外 renderer 的時間／記憶體／聚合成本）。
- 依據實測證據，在 `details.md` 產出 O2 必須補齊的 `compositor`/`viz`/`paint` 清單，並修正 RFC 0122 路線圖中 O1–O5 的規模與風險估計。

**不在範圍內**

- **input、hit test、捲動鏈結、focus、游標**：屬於 O3，原型不管。
- **跨 process script、`RemoteFrame` JS proxy、`postMessage`、`load` 事件跨 process 同步**：屬於 O4，原型不管。
- **完整的 `FrameTree` 跨 process 資料模型與多層嵌套 OOPIF（A 嵌 B 嵌 C）**：屬於 O1，原型先驗證單層「主頁面（A 網站）嵌跨站 iframe（B 網站）」。
- **DevTools 多 target、WebDriver 切 frame、完整 session history 與 WPT 納管**：屬於 O5，原型只記錄測試／截圖同步碰到的問題。
- **在原型中直接實作完整的 `quad_to_target_transform`、Viz 多 `CompositorRenderPass` 或 `SurfaceDependencyTracker` deadline**：這幾項本身就是 O2 的核心工程，原型改以實際測試案例記錄其缺口與影響面，避免原型膨脹。

要解決的 `docs/limitations.md` 項目：沒有（實驗程式碼不進 `main`）。

## 設計概要

原型在 `0134` 分支上以獨立開關（例如 `--oopif-prototype` 或測試用啟動設定）啟用，不影響既有的同 process iframe 路徑：

1. **Browser 端（`crates/browser`）**：
   - 當實驗開關打開、且子 frame 導覽回應決定 commit 到與 main frame 不同的 `SiteInfo` 時，Browser 幫該子 frame 啟動第二個 `RenderProcessHost`（配置新的 `FrameSinkId`、向 Viz 註冊、鎖到該子 frame 的 site），把該導覽 commit 到子 renderer。
   - Browser 把「父 `FrameSinkId` 允許嵌入子 `FrameSinkId`」記進父 renderer 的允許清單（由 IO thread 的 `ChannelHost` 檢查，替代原本寫死的 `msg.check(false)`）。
   - Browser 通知父 renderer 該子 frame 已轉為遠端（帶子 frame 的 `FrameSinkId` 與初始 `LocalSurfaceId`），並在收到父 renderer 回報的 iframe content box 幾何後，轉送 `UpdateVisualProperties` 給子 renderer。
2. **父 renderer 端（`crates/paint`、`crates/compositor`、`crates/renderer`）**：
   - 該 `<iframe>` 在父 renderer 中不再走同 process 的 `ChildFrame` 繪製，改由 `paint` 產出獨立的 `DisplayItemKind::RemoteFrame` chunk（類比 `<canvas>` 的 `DisplayItemKind::Canvas`）。
   - `paint::layerize` 在該 chunk 前後切層；`PaintArtifactCompositor` 將它轉成 `compositor::Layer::Surface`（帶 `LayerProperties`，參與 `PropertyTrees` 的平移、捲動、sticky、fixed 與裁切）。
   - `LayerTreeHostImpl::generate_compositor_frame` 依 paint order 產出 `Material::Surface` quad；當該 iframe 的 content box 大小或 `device_scale_factor` 改變時，主執行緒透過 IPC 回報給 Browser。
3. **子 renderer 端（`crates/renderer`）**：
   - 以 subframe 模式啟動或 commit（viewport 大小由父回報的 content box 決定；文件本身未設不透明背景時，根層 `PictureLayer` 保持透明、`root_background_color` 為 `Color::TRANSPARENT`）。
4. **Viz 端（`crates/viz`）**：
   - 沿用現有的 `SurfaceAggregator` 遞迴合成（headless 為 `Parent → Child` 兩層，視窗模式為 `Browser → Parent → Child` 三層），加上必要的觀測／trace 計時與測試案例，驗證哪些場景直接可行、哪些場景精確失敗。

## 詳細設計

### 待驗證的 8 項實驗矩陣

原型打通後，逐項跑以下 8 組測試並把結果記進 `details.md`：

1. **基本跨站嵌合**：`http://a.test/` 內嵌 `<iframe src="http://b.test/">`，確認兩者在獨立 OS process（不同 PID、各自 `ProcessLock`），在 headless 截圖與視窗模式（兩層 surface 嵌套）都能正確顯示子頁面文字與色塊。
2. **捲動與裁切**：父頁面捲動、iframe 放進 `overflow: auto` 捲動容器內、`position: sticky`／`position: fixed`、`overflow: hidden` 與單層 `border-radius` 裁切，確認捲動走 compositor thread 且畫面不漂移。
3. **Paint Order / z-index 交錯**：父頁面在 iframe 之前與之後各放元素（包含 `z-index` 蓋在 iframe 上方的固定列與半透明方塊），確認層序正確。
4. **背景透明度**：子頁面不設背景色（或設半透明 `rgba`），驗證能透出父頁面的背景色／圖案。
5. **Resize 同步**：動態改 `iframe` 寬高與縮放視窗，量測「父回報幾何 → Browser 轉送 → 子繪出新 frame → Viz 聚合」的端到端延遲，並記錄沒有 `SurfaceRange` / deadline 時實際看到的錯位、白邊或裁切行為。
6. **CSS 效果邊界測試（刻意測出壞掉的項目）**：在 `<iframe>` 或其祖先上分別加 `transform: scale(1.5)`、`transform: rotate(15deg)`、`opacity: 0.5`、`filter: blur(4px)`、`clip-path: circle(...)`、以及「父容器與子頁面內各自有 `border-radius`」，逐項記錄實際畫面錯誤與現有管線卡住的位置，反推 O2 必補的能力與工時。
7. **子 Process 崩潰與安全邊界**：殺掉子 renderer process，確認父頁面照常運作、iframe 格退回背景色不讓 Browser 或父頁當機；以測試模擬被攻破的父 renderer 企圖在 `CompositorFrame` 裡嵌入未授權的 `FrameSinkId`，確認 Browser 擋下並終結該 renderer。
8. **效能、記憶體與測試工具同步成本**：量測第二個 renderer process 的冷啟動時間、額外 RSS 記憶體、`SurfaceAggregator` 兩層聚合的 CPU 時間，以及 headless 截圖／reftest 必須同時等兩個 renderer 出圖的同步問題（供修正 O5 規模）。

## 理由和其他做法（待確認的設計選項）

開始建 `0134` 分支實作前，以下四個設計選擇先列出來確認：

### 決策 1：原型的切入層級

| 選項 | 做法 | 優點 | 缺點 | 效能／成本 |
| --- | --- | --- | --- | --- |
| **A（建議）** | **真實多 process 最小切片**：接進 `WebContents`（掛在 `--oopif-prototype` 或測試旗標下），起兩個真實 `RenderProcessHost`，走完 `paint` → `compositor` → IPC → `ChannelHost` → `Viz` → `WgpuRenderer` | 真實覆蓋 O2 所有跨 process 邊界（layout 幾何同步、透明背景、兩層嵌套、安全檢查、冷啟動與 RSS 成本、截圖同步），量出的數據可直接拿來修正 O1–O5 規模 | 橫跨 `protocol`/`paint`/`compositor`/`renderer`/`browser`/`viz`，原型程式碼約 1,000–1,800 行（但只在 `0134` 分支、不合併） | 可直接量測真實 OS process 啟動時間、IPC 延遲與 RSS 增量 |
| **B** | **只在 `viz` + `compositor` 寫獨立合成測試／範例**：手動組兩個假的 `CompositorFrame` 塞進 `Display` | 改動極小，半天內可完成 | 完全繞過 `paint`/`layerize`/`PaintArtifactCompositor`、iframe 幾何回報、子 renderer 透明背景、多 process 啟動與 `WebContents` 導覽分流，無法量出 O2 的真實難度 | 只能量 `SurfaceAggregator` 微基準，看不到真實瓶頸 |

**對照 Chromium**：Chromium 的 OOPIF 繪製複雜度不在 `SurfaceAggregator` 本身（其實 machopo 的 `SurfaceAggregator` 已會遞迴），而在跨四層的銜接：Blink `RemoteFrameView`（foreign layer + 幾何／viewport intersection 同步）↔ Browser `CrossProcessFrameConnector` / `RenderWidgetHostViewChildFrame` ↔ 子 `WebFrameWidgetImpl` ↔ Viz `FrameSinkManagerImpl`。因此建議選 **A**。

### 決策 2：父 renderer 的 `SurfaceLayer` 怎麼放進 `compositor`

| 選項 | 做法 | 優點 | 缺點 | 效能／成本 |
| --- | --- | --- | --- | --- |
| **A（建議）** | **新增 `compositor::Layer::Surface` 變體**，讓遠端 iframe 走和 `<canvas>`（`Layer::Texture`）一樣的 foreign layer 路徑，掛上 `LayerProperties` 參與 `PropertyTrees` 與 paint order；既有的 `BrowserView` 獨立 `surface_layers` 原型期先不動 | 直接驗證 O2 正式架構：支援 compositor thread 捲動、z-order 交錯、`overflow: hidden` 與單層圓角裁切；同時能精準暴露 `can_be_layer == false` 時無法退回的邊界 | 需動 `paint`（新增 `DisplayItemKind::RemoteFrame`、`layerize` 切層）、`compositor`（`Layer::Surface` 與 `LayerImpl::Surface`）與 `renderer/src/compositing.rs` | 捲動時零 main-thread 重繪，與原生 `PictureLayer` 同速 |
| **B** | **硬塞進現有的 `LayerTreeHost::set_surface_layers()`**（固定 viewport 座標，永遠畫在所有普通層之上） | 幾乎不用改 `paint` 和 `compositor` | z-order 全錯（會蓋掉父頁面的 fixed header / modal）、每次捲動都要回 main thread 重算座標且會與捲動脫節，失去驗證 O2 的意義 | 捲動每幀需 main-thread commit，延遲與漂移明顯 |

**對照 Chromium**：Chromium 正是選項 A（`RemoteFrameView::Paint` 透過 `RecordForeignLayer` 把 `cc::SurfaceLayer` 排入 `PaintArtifact` 與 `LayerList`，並套用 `PropertyTrees`）。因此建議選 **A**。

### 決策 3：原型要不要順便實作 Viz 的進階合成能力（`quad_to_target_transform`、多 `RenderPass`、resize deadline）

| 選項 | 做法 | 優點 | 缺點 | 效能／成本 |
| --- | --- | --- | --- | --- |
| **A（建議）** | **原型只做最小授權檢查與現有 Viz 能力下的端到端嵌合**；`quad_to_target_transform`、多 `CompositorRenderPass`、`SurfaceDependencyTracker` deadline 與 `embed_token` 改為在實驗矩陣實測並記錄確切缺口與工時 | 守住原型 S 規模（快速拿到結論），不把不合併的程式碼寫成半個 O2 | 原型裡的旋轉／縮放／group opacity／filter／雙層圓角 iframe 會如實顯示為壞掉（這正是要記錄的資料） | 投入成本最低、資訊密度最高 |
| **B** | **在原型裡直接補齊 `quad_to_target_transform` 與多 `CompositorRenderPass`** | 原型畫面覆蓋率較高 | 規模從 S 膨脹成 M–L，且原型程式碼依約不合併，等於重工 | 開發成本過高，違反路線圖 P 的定位 |

**對照 Chromium**：Chromium 的 Viz 支援完整 4×4 `quad_to_target_transform`、多 `CompositorRenderPass` 離屏渲染與 4 幀 `SurfaceDependencyTracker` deadline。這正是 O2 之所以在路線圖裡估成 XL 的主因；先在原型量化「沒有它們時究竟壞多少、要改哪幾個檔案」，能讓 O2 的設計更準確。因此建議選 **A**。

### 決策 4：子 frame `LocalSurfaceId` 的分配者

| 選項 | 做法 | 優點 | 缺點 | 效能／成本 |
| --- | --- | --- | --- | --- |
| **A（建議）** | **由 Browser 分配並推進**：父 renderer 送 iframe content box 幾何給 Browser → Browser 遞增子 frame 的 `LocalSurfaceId`，同時通知子 renderer（`UpdateVisualProperties`）與父 renderer（`SetRemoteSurfaceId`） | 安全邊界最乾淨（父 renderer 無法偽造其他 surface 的 token／版本），原型改動極小 | resize 時比 Chromium 多半個 IPC 往返（父 → Browser → 父）；未來 O2 若要加同步 resize deadline 時需評估是否改回父分配 | 每次 resize 多 ~0.1–0.5 ms 本機 IPC 往返，原型期正好可實測差異 |
| **B** | **照 Chromium 由父 renderer 分配（`ParentLocalSurfaceIdAllocator`）**：Browser 只給 `(FrameSinkId, embed_token)`，父 renderer 自己遞增 `parent_sequence_number` 並同步寫入 `SurfaceDrawQuad` 與 `SynchronizeVisualProperties` | 完全對齊 Chromium 現行設計，resize 少一次往返 | 原型要額外處理 child crash／跨站導覽時的 `LocalSurfaceId` 合併與 token 輪換，且目前 `SurfaceManager` 尚未做 deadline 等待，體現不出減少半個往返的好處 | 實作複雜度較高，但可納入 O2 正式設計討論 |

**對照 Chromium**：Chromium 早期也是 Browser 分配，後來為了消除 resize 同步多出來的半個往返才把 `ParentLocalSurfaceIdAllocator` 下放給父 renderer（`RenderFrameProxy` / `ChildFrameCompositingHelper`），並配合 128-bit `embed_token` 防偽造。原型先用 **A**，並量出 resize 往返延遲供 O2 決定要不要上 **B**。

## 分階段

這份原型在確認上面四個設計決定後，於 `0134` 分支分兩段完成：

1. **第 1 段：最小跨站 surface 嵌合端到端打通**
   - `protocol` + `browser` + `viz`：實驗開關、跨站子 frame 啟動第二個 `RenderProcessHost`、parent → child `FrameSinkId` 嵌入授權、幾何轉送。
   - `paint` + `compositor` + `renderer`：`DisplayItemKind::RemoteFrame`、`Layer::Surface` 進入 `PropertyTrees` 與 paint order、子 renderer 透明背景與 content box viewport。
   - 驗收：headless 截圖與視窗兩層嵌套的基本跨站 `<iframe>` 嵌合、捲動、z-order 與透明背景通過自動化測試。
2. **第 2 段：邊界實驗矩陣、安全／崩潰與效能成本量測，產出結論**
   - 跑完實驗矩陣第 5–8 項（resize 延遲與現象、CSS transform/opacity/filter/clip-path/雙層圓角實際失敗紀錄、child crash 與未授權嵌入攔截、冷啟動／RSS／`SurfaceAggregator` 耗時、headless 多 renderer 截圖同步）。
   - 將所有實測數據、O2 必補架構清單、以及修正後的 O1–O5 規模估計寫回 `rfcs/0134-oopif-prototype/details.md` 與這份 `README.md`（程式留在 `0134` 分支不合併，文件結論合併回 `main`）。

## 已決定的事項

1. **走真實多 process 最小切片，而非單純 `viz`/`compositor` 合成範例（決策 1，選 A）**（2026-11-29，使用者決定）：掛在實驗開關下接進 `WebContents`，起兩個真實 `RenderProcessHost` 走完整 `paint` → `compositor` → IPC → `ChannelHost` → `Viz` → `WgpuRenderer`（不合併回 `main`）。不選只寫 `viz` 單元測試（B），因為會繞過跨層幾何同步、透明背景與真實 process 成本，量不出 O2 真正難度。
2. **父 renderer 的遠端 iframe 併入 `compositor::Layer::Surface` 並走 `PropertyTrees`（決策 2，選 A）**（2026-11-29，使用者決定）：比照 `<canvas>` 的 `Layer::Texture` foreign layer 模式，在 `paint` 產出獨立 chunk、`layerize` 切層、`PaintArtifactCompositor` 輸出 `Layer::Surface`；`BrowserView` 既有的獨立 `surface_layers` 原型期不動。不選塞進 `set_surface_layers()`（B），因為 z-order 永遠蓋在所有普通層上方且捲動脫節。
3. **原型只做最小嵌入授權與現有 Viz 嵌合，不在原型中實作 Viz 進階合成能力（決策 3，選 A）**（2026-11-29，使用者決定）：原型新增最小 parent→child `FrameSinkId` 授權檢查即可；`quad_to_target_transform`、多 `CompositorRenderPass`、`SurfaceDependencyTracker` deadline 與 `embed_token` 改為透過實驗矩陣實測失敗現象並換算 O2 工時，守住原型 S 規模。不選在原型一併補齊（B），避免不合併的程式碼膨脹成 M–L 重工。
4. **子 frame 的 `LocalSurfaceId` 先由 Browser 分配並通知子與父（決策 4，選 A）**（2026-11-29，使用者決定）：父 renderer 回報 iframe content box 幾何給 Browser，由 Browser 推進 `LocalSurfaceId` 並同步通知子 renderer 與父 renderer，安全邊界最單純且可直接量測 resize 時多半個往返的延遲。不選先在原型實作 Chromium 的 `ParentLocalSurfaceIdAllocator`（B），留待 O2 正式設計依量測結果決定。
5. **現在先做 P，不等待 RFC 0131；但正式 O1/O2 依賴 RFC 0131**（2026-11-29，使用者決定）：P 只測單一父頁嵌單一跨站 iframe（各 process 僅 1 個 widget）且不合併回 `main`，與正在進行的 RFC 0131 零衝突，可先釐清 O2 的 `paint`/`compositor`/`viz` 不確定性；單一 renderer 容納多個 OOPIF widget（如 A-B-A 嵌套）留待 RFC 0131 合併後由 O1/O2 接手。

## 實驗結論摘要（2026-11-29，Windows 11 實測）

8 項實驗已於 `0134` 分支以真實雙行程（含 Windows AppContainer sandbox）自動化跑完，完整數據與逐項對照見 `details.md`，核心結論如下：

1. **基本跨站嵌合與 Viz 聚合非常順暢，不是瓶頸**：
   - `Layer::Surface` 進入 `PropertyTrees` 後，跨站嵌合（含 headless 與 `BrowserWindow` 兩層嵌套 `Browser → Parent → Child`）、捲動（主文件、`overflow: auto`、`position: fixed`、`position: sticky`）、單層 `border-radius`、`z-index` 交錯覆蓋（含半透明混合）、子頁透明背景（`SetSubframeMode`）與子行程崩潰隔離（`34.42 ms` 重繪 `SAD_FRAME_COLOR`，父分頁存活）全部一次跑通。
   - `SurfaceAggregator::aggregate` 2 層聚合僅 **7.82 µs/frame**（比 1 層僅多 **+0.44 µs**，4 個 OOPIF 亦僅 **15.42 µs**，佔 60Hz 預算不到 0.1%）。
2. **O2 真正的大頭在 CSS 效果邊界（G3 矩陣 + G4 多 RenderPass）**：
   - 實驗 6 證實 `transform: scale(1.5)`、`rotate(15deg)`、`opacity: 0.5`、`filter: blur(4px)`、`clip-path: circle` 與雙層父 `border-radius` 在現有 `paint::layerize` 皆無法成層（且 OOPIF 無法退回父 CPU raster）；更實測到「父 `border-radius: 35px` + 子內部捲動容器 `border-radius: 4px`」在父圓角外直接漏出子頁像素（單 pass `SurfaceAggregator` 的 `rounded_clip` 覆蓋問題）。
   - 因此建議將 O2 拆為三段：**O2a（M，核心嵌合 + `embed_token` + `viewport_intersection` + 多 widget，立刻解鎖 O3）**、**O2b（L，`quad_to_target_transform` + Viz 多 `CompositorRenderPass`）**、**O2c（S–M，resize `SurfaceRange` + deadline + gutter，後置打磨）**。
3. **無 deadline 時動態 resize 穩定 ~53 ms（3 VSync）且必然閃現 1–2 幀 gutter**：
   - 5 次視窗縮放中位數 **52.84 ms**（`52.58–53.37 ms`），放大後 **4.91 ms** 即觀測到舊子畫面停在左上、新展開區露出父背景的過渡幀。這不阻塞 O3/O4，適合放在 O2c 獨立解決。
4. **額外 Process 的記憶體底噪確認正式 O1 必須依賴 RFC 0131 共用 Process**：
   - 第 2 個 sandboxed renderer 冷啟動中位數 **5.10 ms**（含 V8 初始化到首幀 ~25–30 ms），但 OS 記憶體消耗 **23.40 MiB Working Set / 25.98 MiB Private Bytes**（與主分頁 24.56 / 26.45 MiB 幾乎相當），驗證 O1 必須接上 RFC 0131 的 `SiteInstance` 與單 renderer 多 widget 共用機制。
5. **O1–O5 修正規模（合計由 4–6 微調為 5–6.5）**：
   - **O1**：`L` → **L–XL**（`frame_site` ProcessLock + `RemoteFrame` + 依賴 RFC 0131）。
   - **O2**：`XL` → **XL，拆為 O2a（M）+ O2b（L）+ O2c（S–M）**（O2a 先解鎖 O3）。
   - **O3**：維持 **XL**（hit test 矩陣須與 O2b 對齊）。
   - **O4**：維持 **L**（確認父 `load` 須由 Browser 轉接子 `DidFinishLoad`）。
   - **O5**：`M–L` → **L**（headless／`BrowserView` 多 sink 同步比預期瑣碎）。
