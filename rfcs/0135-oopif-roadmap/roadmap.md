# RFC 0135 的路線圖：M3 後半與 M4 的 RFC 切分、順序與平行軌道

這份放「M3 後半與 M4（OOPIF）要開哪些 RFC、規模、相依、平行軌道與每份開始前要定的事」。為什麼要這樣重切、路線圖層級的設計選擇在 `README.md`；對 RFC 0131 與 RFC 0134 的詳細技術剖析與衝突矩陣在 `details.md`，這裡不重複。

## 規模尺規

沿用 [RFC 0122](../0122-site-isolation/roadmap.md) 的基準（以 RFC 0004 renderer 拆 process 為 1）：
- **S**：≤ 0.25
- **S–M**：0.25–0.4
- **M**：約 0.5
- **M–L**：0.65–0.85
- **L**：約 1.0
- 本路線圖刻意**消滅 XL（1.0–1.5）巨石**，最大單張不超過 L。

## 要開的 RFC

代號只在這份裡用，正式開工時配發編號並換成連結。

### 軌道 A：底層圖形升級（與 Process 模型無關，可立刻平行）

| 代號 | 範圍 | 規模 | 依賴 | 主要動到 | 對應原 0122 代號 | 里程碑 |
| --- | --- | --- | --- | --- | --- | --- |
| **G1**（[RFC 0137](../0137-layer-transforms/README.md)，已完成：2026-11-29） | `compositor` + `viz` 任意 2D/4×4 矩陣（`quad_to_target_transform`）：`compositor::TransformNode` 升級矩陣、`SharedQuadState::quad_to_target_transform`、`SurfaceAggregator` 合成父子矩陣、`WgpuRenderer` 依矩陣繪製非軸對齊 quad 與裁切、`paint::layerize` 放寬非平移 transform 成層條件 | **M** | 無（**可立刻開工**） | `compositor`、`protocol::viz`、`viz`、`paint` | 原 O2（G3 缺口） | M4 前置 |
| **G2**（[RFC 0138](../0138-render-surfaces/README.md)，已完成：2026-11-30） | Viz 多 `CompositorRenderPass` 離屏合成：`compositor` 新增 `EffectTree`、`protocol::viz` 支援 `RenderPassDrawQuad`、`SurfaceAggregator` 依需要產出多 pass、`WgpuRenderer` 支援離屏中間紋理與 group `opacity`、`filter`、`mix-blend-mode`、`clip-path` 及多層 `border-radius` 交集 | **M–L** | G1（**可與 R1/W1/W2 平行**） | `compositor`、`protocol::viz`、`viz`、`paint` | 原 O2（G4 缺口） | M4 前置 |

### 軌道 B：M3 後半（共用多 Local-Root 底座、`window.open`、COOP、`document.domain`、COI）

| 代號 | 範圍 | 規模 | 依賴 | 主要動到 | 對應原 0122 代號 | 里程碑 |
| --- | --- | --- | --- | --- | --- | --- |
| **R1**（[RFC 0136](../0136-multi-local-root-foundation/README.md)，已完成：2026-11-30） | 通用多 `LocalRootWidget` 與共用 `RenderProcessHosts` 底座：`BrowsingInstance`/`SiteInstance`、`RenderProcessHosts` 表（1 host 可服務多 `SiteInstance`）、分離 `FrameTreeNodeId` 與 `LocalFrameToken`（免 `closing_views`）、分離 `Page` 與 `LocalRootWidget`、單 compositor thread 多 `ProxyImpl` + 共用 `RasterPool`、`viz::ToSink` + `ViewSinks`、per-widget V8 inspector context group、`ScriptEngineKind` 鎖定與 `ThreadShared` | **M–L** | 無（**可與 G1/G2 平行**） | `protocol`、`compositor`、`bindings`、`dom_api`、`dom_js`、`dom_wasm`、`renderer`、`browser` | 原 W（第 1–2 段重設計）＋分攤 O1/O2 底座 | M3 |
| **W1**（[RFC 0139](../0139-same-site-window-open/README.md)，已完成：2026-11-30） | 同網站 `window.open` 與周圍 API：同步 `CreateNewWindow`、初始 `about:blank` 與其專屬 loader、`opener`、`window.name`、具名查找（`choose a navigable`）、`noopener`/`noreferrer`、`close()`/`closed`、popup blocker 與消耗 user activation、`sessionStorage` 複製、WPT 與 WebDriver 對應測試 | **M** | R1 | `dom`、`dom_api`、`dom_js`、`renderer`、`browser`、`shell` | 原 W（第 3 段） | M3 |
| **W2**（[RFC 0141](../0141-cross-origin-opener-policy/README.md)，已完成：2026-11-30） | `Cross-Origin-Opener-Policy`（COOP）：回應 header 解析、COOP 換 `BrowsingInstance` 與斷開 `opener`、同站一般分頁與 `--single-process` 換頁策略確認 | **S–M** | W1 | `net`、`browser`、`protocol` | 原 W（第 4/5 段） | M3 |
| **W3**（[RFC 0149](../0149-popup-blocker-ui/README.md)，已完成：2026-12-02） | Popup blocker 提示與手動放行 UI（可獨立後置，不阻塞 M3/M4）：`WebContents` 記錄該頁被擋下的彈出視窗清單（導覽換頁清空）、Horizontal 與 Sidebar 兩套版面與明暗主題的網址列圖示按鈕、浮動清單點擊重開單一彈窗，以及 `Profile` 層 per-origin `ContentSettings`「一律允許彈出視窗」持久化設定（Chromium `PopupBlockerTabHelper`） | **S–M** | W1（不阻塞 `W2`/`X`/M4） | `browser`、`shell`、`ui` | 新增（原列於之後的可能） | M3 打磨 |
| **G**（[RFC 0140](../0140-document-domain/README.md)，已完成：2026-12-02） | `Origin-Agent-Cluster` 與 `document.domain`：預設 origin-keyed agent cluster、`?0` 退出為 site-keyed、`window.originAgentCluster`、`document.domain` getter/setter 與 same origin-domain 跨 window 檢查 | **S–M** | M2（可隨時獨立穿插） | `dom_api`、`dom_js`、`bindings`、`renderer`、`browser` | 原 G | M3 |
| **X**（[RFC 0145](../0145-cross-origin-isolation/README.md)，已完成：2026-12-01） | cross-origin isolated（COEP + `SharedArrayBuffer`）：`Cross-Origin-Embedder-Policy`（`require-corp`、`credentialless`）、CORP embedder policy 切換、report-only、`crossOriginIsolated`、`SharedArrayBuffer`、高精度計時器、`SiteInfo` 加入隔離維度 | **M** | W2、RFC 0128（CORP） | `browser`、`net`、`dom_api`、`bindings` | 原 X | M3 |

### 軌道 C：M4（OOPIF 核心、輸入、腳本、工具與預設啟用）

全軌道在 `T1` 之前皆以 `--site-per-process` 旗標保護（預設關閉）。

| 代號 | 範圍 | 規模 | 依賴 | 主要動到 | 對應原 0122 代號 | 里程碑 |
| --- | --- | --- | --- | --- | --- | --- |
| **F1**（[RFC 0142](../0142-oopif-frame-tree/README.md)，已完成：2026-11-30） | Browser 跨 process `FrameTree`、`frame_site` `ProcessLock` 與 `RemoteFrame` 結構骨架：`FrameTree` 每個節點各自持有 `current` + `speculative` 雙槽位（`SiteInstance`／`LocalFrameToken`）與他 process 的 `RenderFrameProxy`（`RemoteFrameToken`）、同 `BrowsingInstance` + 同 `SiteInfo` 共用 process、同步複製狀態（`FrameReplicationState`：name、origin、sandbox）、`ProcessLock` 改查 `frame_site`/origin、子行程崩潰與 sad frame 狀態 | **M–L** | R1 | `browser`、`protocol`、`renderer` | 原 O1 | M4 |
| **F2**（[RFC 0144](../0144-oopif-compositing/README.md)，已完成：2026-12-01） | OOPIF 正式畫面嵌合與測試多 sink 底座：`DisplayItemKind::RemoteFrame` → 單一 `Layer::Surface` 掛進 `PropertyTrees`（同步遷移 `BrowserView` 刪除 `surface_layers`/`over_surfaces`，直接吃 G1/G2 完整效果）、128-bit `embed_token` 進 `LocalSurfaceId`、Browser／Viz 零例外 `FrameSinkHierarchy` 授權、`!is_main_frame` 透明根層、`viewport_intersection` 跨 process 裁切與離屏節流、paint holding fallback 對齊 Chromium、sad frame UI、Viz `FrameTokenChanged` 與 `WebContents` 多 local root 收斂同步及 `headless` 多 sink 底座 | **M** | F1、G1、G2 | `paint`、`compositor`、`renderer`、`browser`、`viz`、`shell` | 原 O2（核心嵌合）＋原 O5（多 sink 底座） | M4 |
| **I1**（[RFC 0146](../0146-oopif-hit-test-and-input/README.md)，已完成：2026-12-01） | 跨 process Hit Test 與指標／捲動分派：Viz／Browser `HitTestRegionList`（直接共用 G1 矩陣模型）、滑鼠移動／點擊／wheel 座標換算與跨 process 分派、子 frame 捲動鏈結（scroll bubbling）回傳父頁面、游標同步、pointer capture | **M–L** | F2 | `viz`、`compositor`、`browser`、`shell`、`renderer` | 原 O3（上半） | M4 |
| **I2**（[RFC 0148](../0148-oopif-focus-and-keyboard/README.md)，已完成：2026-12-01） | 跨 process Focus、鍵盤、Tab 穿梭與選取：Browser 維護 focused frame、跨 process `focus`/`blur` 通知、Tab / Shift+Tab 跨 process 進退 frame、鍵盤路由至 focused local root、跨行程選取 active/inactive 與單一 caret、未消耗鍵盤捲動冒泡（網頁 IME 與剪貼簿留待單行程實作後接入） | **M** | I1 | `browser`、`renderer`、`dom`、`dom_api`、`protocol`、`shell` | 原 O3（下半） | M4 |
| **S1**（[RFC 0147](../0147-cross-process-script/README.md)，已完成：2026-12-02） | 跨 process Script 與生命週期（統一代理）：`RemoteDOMWindow` / `RemoteWindowProxy`（涵蓋遠端 `<iframe>` 的 `parent`/`top`/`frames[i]`/`length`/具名查找，**以及跨網站 `window.open` 的 `opener`**）、經過 Browser 的 `postMessage` 與 **跨 renderer `MessagePort`**、遠端 `location`、`close()`/`focus()`/`blur()`、跨 process `load`/`<iframe onload>` 接力與 lazy load | **L** | F1、W1（**可與 F2/I1/I2 平行**） | `dom_api`、`dom_js`、`renderer`、`browser`、`protocol` | 原 O4（含 0131 移入的 `MessagePort` 與跨站 popup） | M4 |
| **T1**（[RFC 0150](../0150-site-isolation-default/README.md)，已完成：2026-12-02） | 工具、自動化、WPT 驗收與預設啟用：DevTools 多 target 與 `Target.setAutoAttach` 覆蓋 OOPIF、WebDriver 跨 process `SwitchToFrame`、`scenarios` 跨 process 支援、量測工具多 process 確認、WPT 全量預期更新、將 `--site-per-process` 切換為預設並清理舊路徑 | **M–L** | F2、I2、S1 | `shell`、`driver`、`scripts`、`tests/wpt` | 原 O5（收斂版） | M4 |
| **G3**（[RFC 0151](../0151-resize-surface-sync/README.md)，已完成：2026-12-02） | Resize 視覺同步（可獨立後置）：`SurfaceManager` 依 `(FrameSinkId, LocalSurfaceId)` 保留多版本（每 sink 上限 4＋單一 pending 繼承剩餘 deadline＋`expired_dependencies` 防重複卡頓）、`SurfaceRange`（primary + fallback）、4 幀 deadline 追蹤與提早解鎖、非拉伸 gutter 填充（配獨立 `gutter_color`）、將 `ParentLocalSurfaceIdAllocator` 下放父端（RFC 0144 決策 3 定案） | **S–M** | F2（不阻塞 T1） | `viz`、`protocol::viz`、`compositor`、`paint`、`renderer`、`browser`、`shell` | 原 O2（G5 缺口） | M4 打磨 |

**合計規模估計**：
- **M3 剩餘**（`R1` + `W1` + `W2` + `G` + `X`）：約 **2.4–2.8**（原 0122 估 2.5，其中 `R1` 已預先吸收部分原 M4 的多 widget 改造成本）。
- **M4 完整**（`G1` + `G2` + `F1` + `F2` + `I1` + `I2` + `S1` + `T1` + `G3`）：約 **5.0–6.0**（與 RFC 0134 實測修正吻合，且無任何 XL 巨石）。

### 軌道 D：M4 之後（wasm 文件的 frame，engine 共用的 frame 樹）

2026-12-01 加的，不屬於 M4、不擋 `T1`。規模還沒估：先要定下面「每一份開始時要定的」那一條。

| 代號 | 範圍 | 規模 | 依賴 | 主要動到 | 對應原 0122 代號 | 里程碑 |
| --- | --- | --- | --- | --- | --- | --- |
| **E1** | `dom_wasm` 的 iframe：wasm 文件的子文件（現在只有最上層的 frame，iframe 沒有子文件；JS 頁面的 iframe 載入 wasm 文件時它的 script 不執行）。草稿先定 engine 是每個 renderer 一個還是每個 frame 一個 | 待定 | S1 | `dom_wasm`、`dom_api`、`browser`、`renderer` | 無 | M4 之後 |
| **E2** | engine 共用的 frame 樹：把 `dom_js` 的 frame 表（page、local root、frame、遠端 frame 的記錄和 parent／owner 的關係，約 570 行；`dom_wasm` 沒有對應）搬到和 engine 無關的地方，`dom_js` 只留每個 frame 的 V8 資料（`FrameId` 對回去），`dom_wasm` 改用同一份。不改行為。照 `E1` 定的形狀搬，可以併進 `E1` | **M**（做到底、連 `dom` 隱含的 iframe ↔ 文件也換成 frame 物件是 **L**） | E1 的草稿定案、S1、I2 | `dom`、`dom_api`、`dom_js`、`dom_wasm` | 無 | M4 之後 |

## 相依圖與雙軌平行規劃

```
【軌道 A：圖形前置（零依賴 R1，可立刻開始）】
  G1 (M) ──► G2 (M–L) ──────────────────────────┐
                                                ▼
【軌道 B：M3 後半（可與軌道 A 雙機平行）】       │
  R1 (M–L) ──► W1 (M) ──┬──► W2 (S–M) ──► X (M) │
     │            │     └──► W3 (S–M, 可後置)   │
     │  (獨立穿插) │       G (S–M)              │
     │            │                             │
     ▼            ▼                             ▼
【軌道 C：M4 OOPIF（--site-per-process 保護）】
  F1 (M–L) ──┬──► F2 (M) ──┬──► I1 (M–L) ──► I2 (M) ──┐
             │             │                          ├──► T1 (M–L) [切預設]
             │             └──► G3 (S–M, 可後置)       │
             └──► S1 (L, 亦依賴 W1，可與 F2/I1/I2 平行)┘
```

**建議的雙機平行分工節奏**：
1. **第一波（完全零衝突）**：裝置 1 跑 **軌道 A（`G1` → `G2`）**；裝置 2 跑 **軌道 B（`R1` → `W1` → `W2`）**。（空檔可隨時插入 `G` 或 `X`。）
2. **第二波（`R1` 與 `G2` 合併後）**：先一起過關 **`F1`**，接著立刻分岔：裝置 1 跑 **`F2` → `I1` → `I2`**（畫面與輸入線），裝置 2 平行跑 **`S1`**（跨 process script 與 `MessagePort` 線）。
3. **第三波（收官）**：匯合完成 **`T1`** 並切換預設；**`G3`**（resize deadline）可視體感隨時接在 `F2` 之後任何時間點獨立完成。

## 里程碑

| 里程碑 | 做完之後 | 涵蓋代號 |
| --- | --- | --- |
| **M3** | 通用多 `LocalRootWidget` 底座完成；同網站 `window.open`/`opener`、COOP、`Origin-Agent-Cluster`/`document.domain`、COEP/`SharedArrayBuffer` 皆照 Chrome 運作 | （已完成 RFC 0130 `sandbox`）+ `R1`、`W1`、`W2`、`G`、`X` |
| **M4a（圖形就緒）** | `compositor`/`viz` 支援任意 2D/4×4 矩陣與多 `CompositorRenderPass` 離屏合成（一般網頁即刻受益） | `G1`、`G2` |
| **M4b（OOPIF 可顯示可互動）** | `--site-per-process` 下跨網站 `<iframe>` 具完整畫面、點擊、捲動、焦點與輸入，跨站 `window.open` 與 iframe 支援完整跨 process script 與 `MessagePort` | `F1`、`F2`、`I1`、`I2`、`S1` |
| **M4（完整 Site Isolation 上線）** | DevTools／WebDriver／WPT 全數支援 OOPIF，`--site-per-process` 成為預設；跨網站 iframe 與頁面徹底隔離於不同 OS process | `T1`（＋可選 `G3`） |

## 每一份開始時要定的（先記下來）

- **`G1`**：`quad_to_target_transform` 採用 2D 仿射矩陣（6 float）還是完整 4×4 矩陣（16 float，方便日後 3D transform 與透視）；`WgpuRenderer` 非軸對齊裁切走 stencil buffer 還是 fragment shader 裁切平面；矩陣型別放在 `gfx` 供後續 `I1` 的 `HitTestRegion` 共用。
- **`G2`**：`CompositorRenderPass` 離屏紋理的 pool 與記憶體預算上限（延續 RFC 0123 的 GPU 記憶體限制）；`WgpuRenderer` filter shader 的首批涵蓋清單（`blur`、`opacity`、`drop-shadow`、`color-matrix`）；多層 `border-radius` 交集與 `clip-path` mask pass 的觸發條件。
- **`R1`**：`FrameTreeNodeId` vs `LocalFrameToken` 在 `protocol`、`browser::frame_tree`、`dom_api` 的確切型別名稱與邊界；`Page` vs `LocalRootWidget` 拆分後的 `ScriptEngine` trait 介面；`RenderProcessHosts` 支援 1 host 多 `SiteInstance` 時的回收條件；`RendererMsg::CreateView` 改為 `CreateLocalRoot`（或同等命名）以同時相容頂層分頁與未來 OOPIF；wasm `ScriptEngineKind` prescan 是否照舊 `0131` 設計直接納入。
- **`W1`**：直接檢視舊 `0131` 第 3 段已踩過的細節（同步 `CreateNewWindow`、初始 `about:blank` loader、跨網站 iframe 開同網站視窗的臨時處理、popup blocker 自動化開關），確認是否全數沿用。
- **`W2`**：COOP 涵蓋的值（`same-origin`、`same-origin-allow-popups`、`unsafe-none`、`noopener-allow-popups`）；是否在此份一併重估 RFC 0124 留下的 `--single-process` 換頁策略。
- **`W3`**：採極簡版（僅當頁被擋清單＋單次點擊重開）或完整版（一併在 `Profile` 引入 per-origin content settings「一律允許此網站彈出視窗」）；`shell` 通用 chrome 浮動泡泡的元件歸屬與 Horizontal／Sidebar 兩套版面定位方式；每頁保留被擋彈窗的上限。
- **`G`**：設過 `document.domain` 後的 V8 security token 更新方式（對照 Blink 原始碼）；與 site-keyed process lock 的並存檢查。
- **`X`**：`SharedArrayBuffer` 只對 `crossOriginIsolated` 開放的 V8 接法；高精度計時器精度調整；`SiteInfo` 加入隔離維度後對 `admits`/`allows` 的影響。`SiteInfo`／`ProcessLock` 加維度和 `F1` 的 origin 維度（送 `Origin-Agent-Cluster: ?1` 的 origin）改的是同一個地方，先做的那份加維度（[RFC 0140](../0140-document-domain/README.md) 已決定的事項第 3 條）。
- **`F1`**：`FrameTree` 的 `RenderFrameHost`／`RenderFrameProxyHost` 資料結構；`about:blank`、`srcdoc`、`data:`、`blob:` 子 frame 的歸屬規則；跨站子 frame 導覽取消與父 `begin_id` 釋放；子行程 crash 後重整／重新導覽的恢復流程。`ProcessLock` 改查 `frame_site` 時，lock 的 key 加 origin 的維度，給送 `Origin-Agent-Cluster: ?1` 的 origin（Chrome 桌面版的 `IsProcessIsolationForOriginAgentClusterEnabled`），主 frame 和 iframe 一起做，做完拿掉 `docs/limitations.md` 對應的那條（[RFC 0140](../0140-document-domain/README.md) 已決定的事項第 3 條）。
- **`F2`**：128-bit `embed_token` 的產生與輪換時機（防猜測 `FrameSinkId`）；`viewport_intersection` 更新頻率與離屏節流閾值；統一 main frame 與子 frame 的 paint holding fallback 機制（RFC 0124 留下的待定項）；`headless` 與 `BrowserView` 多 sink 同步協定。
- **`I1`**：Hit test 放在 Viz（`HitTestAggregator` + `HitTestQuery`）還是 Browser；`HitTestRegion` 如何處理穿透（`pointer-events: none`）與重疊父元素（z-order）；滑鼠拖曳／捲動鏈結跨 process 邊界的手交規則。
- **`I2`**：`document.hasFocus()` 與 `window` `focus`/`blur` 事件跨 process 順序；Tab 鍵在父子 process 間進入／退出的邊界協定；剪貼簿與選取互斥。
- **`S1`**：`RemoteDOMWindow` 在 V8 的跨源 access check / named property interceptor 實作（對照 Blink `RemoteWindowProxy`）；`postMessage` 序列化大小上限與 structured clone 邊界；跨 renderer `MessagePort` 的 `ipc` channel/pipe 轉接與 entangled port 遷移；父 `window.onload` 等待遠端 `DidFinishLoad` 的超時與取消處理。
- **`T1`**：DevTools `Target.setAutoAttach` 的 OOPIF target 命名與扁平 session 路由；WebDriver `SwitchToFrame` 跨 process 轉發與 stale element 處理；`--site-per-process` 切換為預設後的舊路徑清理清單。
- **`E1`**：engine 是每個 renderer 一個（現在的做法，process 的鎖裡有 engine 的種類：JS 頁面裡的 wasm iframe 就是另一個 process 的 frame，走 `S1` 的遠端 window，`dom_wasm` 自己的 renderer 裡只要 wasm 嵌 wasm 的樹）還是每個 frame 一個（同一棵樹裡兩種 engine 的 frame）。這決定 `E2` 的表長什麼樣。
- **`E2`**：`E1` 定了才開始：先搬會照 `dom_js` 的需要猜 `dom_wasm` 的，搬完再改一次。規模是 2026-12-01 從行數和使用處估的，沒有試做（`FrameId` 留著當編號，`renderer` 經過 `ScriptEngine` 用它的 217 處大多不動；`ScriptEngine` 拿 `FrameId` 的方法 63 個，兩個 engine 各實作一份；`dom` 隱含樹的存取約 200 處，只有做到底才動）。
- **`G3`**：`SurfaceManager` 每個 sink 保留的舊 `LocalSurfaceId` 數量上限；4 幀 deadline 的實測體驗調整；是否將 `LocalSurfaceId` 分配下放給父 renderer（`ParentLocalSurfaceIdAllocator`）。

## 達成 M4 後仍殘餘的已知邊界

延續 [RFC 0122](../0122-site-isolation/roadmap.md) 的紀錄，供未來更新 `docs/limitations.md`：
- 同一個 site 下的不同 origin（子網域）仍在同一個 process（照 U1 決定）。
- 尚無 GPU process 與獨立 Network service process。
- 尚未把無 `allow-same-origin` 的 sandboxed iframe 隔離至獨立 opaque process（待「之後的可能」）。
- Chromium 自己列出的既有邊界（例如 ORB 不保護的媒體／二進位資源、SameSite cookie 與 user activation 訊號仍信任部分 renderer 回報）。
