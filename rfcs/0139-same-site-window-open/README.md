# RFC 0139：同網站 `window.open`、`opener` 與周圍 API

- 開始日期：2026-11-30
- 狀態：✅ 已完成：2026-11-30（進度與驗收見 `progress.md`）
- 細節：`details.md`

[RFC 0135](../0135-oopif-roadmap/README.md) 路線圖的 **`W1`**（接在已完成的 `R1` [RFC 0136](../0136-multi-local-root-foundation/README.md) 通用多 `LocalRootWidget` 與共用 `RenderProcessHosts` 底座之上；取代原 [RFC 0131](../0131-window-open/README.md) 第 3 段並修補初始 `about:blank` loader 與跨站 iframe `ProcessLock` 邊界）。

## 摘要

`R1`（[RFC 0136](../0136-multi-local-root-foundation/README.md)）已打通單一 `RenderProcessHost` 承載多個 `Page` 與多個 `LocalRootWidget` 的底座，但網頁端仍沒有 `window.open`、`window.name`、具名分頁查找、`window.close()` 與 `sessionStorage` 複製，導致依賴彈出視窗的網站直接拋出 `TypeError`，WPT 亦有大量測試停在 `window.open`。本份直接接在 `R1` 底座上實作**同網站 `window.open` 與周圍 API**：透過同步 `CreateNewWindow` 由 Browser 核對 `allow-popups` sandbox 與 popup blocker、建立同 `BrowsingInstance` / 同 `SiteInstance` 的分頁並複製 `sessionStorage` 與配發初始 `about:blank` 專屬 loader；在 renderer 同步建立新 `Page` + `LocalRoot` + 初始空白文件，補齊 `opener`、`window.name`、具名查找（HTML 的 choose a navigable）、`noopener`/`noreferrer`、連結 `rel=opener`、消耗 user activation、`window.close()`/`closed` 與跨分頁導覽發起者驗證，並保留跨網站遠端 window 給後續的 **`S1`**、COOP 給緊接著的 **`W2`**。

## 動機

現況（2026-11-30，`main` `1f805841`；各 crate 符號盤點見 `details.md`）：

1. **核心 Web API 缺席**：`Window` 上沒有 `open()` 與 `name`，`opener` 恆為 `null`，`close()` 不做事，`closed` 只反映已移除的 iframe；連結的 `target` 每次都開獨立分頁而不重用同名分頁，script 觸發的點擊開新分頁也不走 popup blocker。
2. **`R1` 底座已就緒但尚未對一般網頁啟用**：`RenderProcessHosts`、`BrowsingInstanceId`、`PageState` / `LocalRootWidget`、`retired_roots`、隱藏分頁 `DidFinishLoad` 與多 `context_group` 皆已合入 `main` 並通過雙模式整合測試，`W1` 是第一個將此底座交付給真實網頁與使用者互動的功能 RFC。
3. **解鎖大量 WPT 與 wdspec**：原 [RFC 0131](../0131-window-open/details.md) 盤點已有逾百份納管測試檔受 `window.open` 阻擋（含 `url/failure.html`、`webstorage/`、`html/browsers/sandboxing/`、`initial-empty-document/`、`browsing-context-names/` 與 wdspec `new_window`/`execute_script`）。
4. **吸收舊 `0131` 第 3 段教訓並補齊缺口**：舊 `0131` 分支（`5eed93d7`）已實戰驗證 `CreateNewWindow`、跨分頁 `InitiatedElsewhere`、具名查找、`close()` 等核心機制，但也暴露出初始 `about:blank` 缺少專屬 Browser loader、跨網站 `<iframe>` 呼叫 `window.open` 時與 `ProcessLock` 衝突、初始空白頁 `document.title` 未同步等細節，在 `W1` 一次對齊處理。

**目標**

1. 實作 `window.open(url, target, features)`（解析 `noopener`、`noreferrer`、`popup` 等關鍵 features）、`window.opener`（可設為 `null`）、`window.name`（跨導覽與換 renderer 保留）、具名查找（涵蓋同 `BrowsingInstance` 關聯分頁與子 frame）、`window.close()` 與 `window.closed`。
2. 同網站（且發起者與當前 `ProcessLock` 相容）的彈出視窗開在 opener 同一個 `RenderProcessHost` 與 `BrowsingInstance` 裡，同步回傳活著的 `Window`，其初始 `about:blank` 擁有正確的 creator origin、sandbox 繼承、專屬 Browser `initial_loader`（可供 `fetch()`、`document.cookie`、`blob:` 使用）與複製自 opener 的 `sessionStorage`。
3. 沒有 transient user activation 時由 Browser popup blocker 擋下（自動化模式比照 Chrome wptrunner 放行），放行後消耗 transient user activation；sandbox 無 `allow-popups` 由 renderer 與 Browser 雙層擋下並寫 console；連結的 `target` 與 `rel=opener` 統一走同一套具名查找與開窗邏輯。
4. 修正 `about:demo`、新增 `window-open` 情境測試、跑通對應的 WPT 與 wdspec 測試並更新預期結果。

**不在範圍內**

- 跨網站的 `opener` 與跨 process `RemoteDOMWindow` / `postMessage`（歸入 M4 **`S1`**，見 [RFC 0135](../0135-oopif-roadmap/README.md) 已決定的事項第 1、4 條）。
- `Cross-Origin-Opener-Policy`（COOP）與同站一般分頁是否共用 process 重估（下一張 **`W2`**）。
- 跨 renderer 的 `MessagePort`（歸入 **`S1`**）、`BroadcastChannel`、`SharedWorker`。
- 新的作業系統視窗與 `features` 中的視窗幾何尺寸（`width`/`height`/`left`/`top`）：彈出視窗一律開為新分頁。
- Popup blocker 擋下時的網址列提示圖示與重開 UI（已排入 [RFC 0135](../0135-oopif-roadmap/roadmap.md) 路線圖的可選項目 **`W3`**）。

要解決的 `docs/limitations.md` 限制：
- 「Window 的具名屬性」與「iframe」中「沒有 `window.name`」的部分；
- 「Web Storage」中 `sessionStorage` 的「新分頁不複製（沒有 `window.open`）」；
- 「user activation」中「沒有『用掉』activation」；
- 「`postMessage`」中「只能給同一個分頁裡的 window（沒有 `window.open` 和 `opener`）」改為僅限同網站／同 renderer 的相關分頁；
- 「跨源的 window」中「`close()` 什麼都不做，`opener` 一律是 `null`（沒有 `window.open`）」；
- 「iframe 的 `sandbox`」中「`window.open`」的部分；
- 「連結開新分頁」中「沒有 `window.open`；`target` 每次都開新的、不重用；script 點擊不看 user activation」；
- 「WPT 的 wdspec」中 `window.open`、`window.close` 的缺項。

## 設計概要

給網頁作者與使用者：

- `const w = window.open('/child', 'panel')` 在使用者點擊後開啟同網站新分頁並立即回傳 `Window`：同網站下可同步操作 `w.document`、`w.location`、`w.postMessage(...)`，新分頁內的 `window.opener` 指向原視窗，且初始 `sessionStorage` 為開啟當下原分頁的複本；呼叫 `window.open('')` 或 `about:blank` 時留在初始空白頁並可合法呼叫 `w.fetch()` 與 `w.document.cookie`。
- 再次呼叫 `window.open('/other', 'panel')` 或點擊 `<a target="panel">` 會找到既有同名分頁並導覽它，不重複開新分頁；`<a target="_blank" rel="opener">` 會保留 `opener` 並進同一個 renderer，預設 `<a target="_blank">` 與 `window.open(..., 'noopener')`／`'noreferrer'` 則開在獨立 `BrowsingInstance`、回傳 `null` 且沒有 `opener`。
- 由 script 開啟（或 session history 僅 1 筆）的頂層視窗可透過 `window.close()` 關閉分頁，且 `closed` 立即變為 `true`、關聯視窗的 `opener` 同步變為 `null`。
- 沒有使用者啟動（transient user activation）的 `window.open` 或 script 觸發的連結開窗會被 popup blocker 擋下並回傳 `null`；成功開啟視窗後會消耗此次啟動。

給改 machopo 的人：

- **直接建在 `R1` 三層架構之上**：`Page`（`PageToken` / `PageId`）新增同組關聯標記（Blink 的 `Page::RelatedPages`）供具名查找；`CreateNewWindow` 回覆直接帶回 `R1` 的三身分（`PageToken`、`LocalFrameToken`、`DevToolsFrameToken`）、`FrameSinkId`、`VisualProperties` 與 Browser 預先登記好的 `initial_loader`，徹底省去舊 `0131` 的 `closing_views`、重用 token 與無 loader 缺口。
- **嚴守 `ProcessLock` 與 Browser 權威 origin**：跨分頁 `BeginNavigation`（例如 opener 設 `w.location`）由 `BrowserView` 在同一 `RenderProcessHost` 的其他分頁裡查回 Browser 端 `InitiatorState`；跨站 iframe 在 OOPIF 前若與當前 host 的 `ProcessLock` 衝突，絕不放寬鎖。

## 詳細設計

本份定出 5 項設計選擇（詳細的符號對照、`R1` 差異、協定欄位與 WPT 盤點見 `details.md`），每一節最後標明選定方案（理由見「已決定的事項」）。

### 決策 1：同步 `CreateNewWindow` 與初始 `about:blank` 專屬 `initial_loader`

| 選項 | 做法 | 優點 | 缺點 |
| --- | --- | --- | --- |
| **A（建議）** | **同步 `RendererHostMsg::CreateNewWindow`（`sync_call_of(Some(local_root), ...)`）並在 `CreateNewWindowReply::Created` 內附帶 Browser 預先登記的 `initial_loader: u64`**：Browser 核對 sandbox 與 popup blocker 後，對非 `noopener` 新分頁呼叫 `WebContents::new_window_in`（同 `SiteInstance`/host、複製 `sessionStorage`、設定初始 origin/sandbox 與 `name`、登記 `ViewSinks` 並以該初始 origin 登記 `initial_loader`），由 `BrowserView` 加入分頁列後回覆 `{ page, local_root, devtools_frame_token, frame_sink_id, visual_properties, hidden, focused, initial_loader }`；renderer 在同一次呼叫內透過 `ScriptEngine` 建好 `PageId`、`LocalRoot` 與初始 `about:blank`（記錄 `initial_loader`），將新 `LocalRootWidget` 暫放 `ThreadState::pending_opened_roots`，待當前 task 結束回到 `RenderThread` 外層立即掛入 `local_roots` 與 `pages`（同時接上初始文件與已建立的子 frame）。`noopener` 則開獨立 `BrowsingInstance` 由 Browser 導覽並回傳 `Ignored`（`window.open` 回 `null`） | 完全對齊 Chromium（`[Sync] FrameHost::CreateNewWindow` + `ShowCreatedWindow`）與 `R1` 三身分模型；`window.open` 返回當下即可同步操作 `w.document`、`fetch()`、`document.cookie`、`blob:`、`localStorage`/`sessionStorage`，不踩 IO thread 無 loader 的壞訊息，且補齊舊 `0131` 缺口 | Renderer main thread 同步等待 Browser UI thread 一次（與 Chromium 相同）；`RenderFrames` 需替尚未 `CommitNavigation` 的初始 `about:blank` 記一格 `initial_loader`（約 20 行） |
| **B** | **同步 `CreateNewWindow` 但不配發 `initial_loader`（照舊 `0131` `5eed93d7`）**：初始 `about:blank` 沒有自己的 loader，等真的導覽 commit 後才有 loader | 少改約 20 行 `RenderFrames` 與 `CreateNewWindowReply` | 初始 `about:blank` 無法合法呼叫 `document.cookie`、`fetch()` 或 `URL.createObjectURL()`，直接違反 [RFC 0135 details.md](../0135-oopif-roadmap/details.md) 應繼承的第 7 項設計，也會卡住 `about-blank-toplevel` 類 WPT |

**對照 Chromium**：Chromium 的 `LocalMainFrameHost` / `FrameHost::CreateNewWindow` 是 `[Sync]` Mojo 呼叫，由 `RenderFrameHostImpl::CreateNewWindow` 決定放行與否並在回覆前 `ShowCreatedWindow`，同時在建新 `RenderFrameHost` 時便配好繼承 creator origin 的 `URLLoaderFactory` 與 `StorageKey`。定了 **A**（已決定的事項第 1 條）。

---

### 決策 2：跨網站 `<iframe>` 呼叫 `window.open`（無 `noopener`）時與 `ProcessLock` 的衝突處理

在 M4 `F1`（OOPIF）完成前，頁面 A（`https://a.test`）內嵌的跨網站 iframe B（`https://b.test`）仍住在鎖定 `a.test` 的 renderer process 裡。當 B 呼叫 `window.open` 時，新視窗初始 `about:blank` 的頂層 origin 是 `b.test`，與 host A 的 `ProcessLock`（`a.test`）不相容。

| 選項 | 做法 | 優點 | 缺點 |
| --- | --- | --- | --- |
| **A（建議）** | **嚴守 `ProcessLock`，不相容時退回跨站隔離路徑（回傳 `Ignored`）**：Browser 在 `create_new_window` 計算發起者文件的 `SiteInfo::of_document`（或 sandbox 產生的 opaque origin）；若 `site_info::allows(host.site_info(), initiator_site)` 成立（同網站主頁、同網站 iframe、或 opaque origin），開在 opener 同一個 host 並建立同 process `opener`；若不成立（跨網站 iframe 開窗），絕不把 `b.test` 頂層分頁放進鎖 `a.test` 的 host，改照 `noopener`／尚未有遠端代理的跨站彈窗方式由 Browser 在新 host 開啟目標網址並回覆 `Ignored`（`window.open` 回 `null`） | 100% 守住 M2 `ProcessLock` 安全紅線，絕不讓 `a.test` 行程取得 `b.test` 的頂層 loader、cookie 或 storage，也不會觸發 `ProcessLockMismatch` 誤殺分頁；待 M4 `F1` 將跨站 iframe 拆至 `b.test` 行程後自動無縫切回同 process 路徑，零技術債 | 在 `F1`/`S1` 完成前，跨網站 iframe 呼叫 `window.open` 拿不到同步 `Window`（與跨網站頂層彈窗行為一致，記於 `docs/limitations.md`） |
| **B** | **仍將新分頁留在 host A，並在 `register_loader`／`OpenStorageArea` 對初始 `about:blank` 放寬 `ProcessLock`** | 跨網站 iframe 暫時能同步拿到 `about:blank` window | 直接破壞 `ProcessLock` 安全邊界，被攻破的 `a.test` renderer 可借跨站 iframe 冒領 `b.test` 的頂層 cookie／storage，且 `F1` 須拆掉特判 |
| **C** | **留在 host A 但強制把初始 `about:blank` 設為 opaque origin** | 不會違反 `ProcessLock` | 跨網站 iframe 對自己剛開出的視窗呼叫 `w.document` 立刻丟 `SecurityError`，既不符規範又與選項 A 同樣不能用，還多了假行為 |

**對照 Chromium**：Chromium 在 site isolation 下跨站 iframe 本來就住在 `b.test` 自己的 process，因此自然滿足 `ProcessLock`；在未拆 OOPIF 的過渡期，絕不為了相容放寬 process lock。定了 **A**（已決定的事項第 2 條）。

---

### 決策 3：同 process 彈出視窗導覽至跨網站（Process Swap）時的 `W1` 行為

| 選項 | 做法 | 優點 | 缺點 |
| --- | --- | --- | --- |
| **A（建議）** | **跨網站 commit 換新 `RenderProcessHost` 但留在同一個 `BrowsingInstance`，舊 renderer 依 `R1` 正常走 `DestroyLocalRoot`**：換行程後舊 renderer 內其他分頁拿著的舊 window 變為 `closed == true`、`opener == null`，新行程透過 `CommitNavigation.frame_name` 保留 `window.name`；跨 process 的 `RemoteDOMWindow` / `RemoteWindowProxy` 依 [RFC 0135](../0135-oopif-roadmap/README.md) 統一留待 **`S1`** | 完全遵守 RFC 0135 決策 1、4，不在 `W1` 重蹈舊 `0131` 先做 top-level 特化代理再被 M4 重寫的覆轍；直接復用 `R1` 的 `DestroyLocalRoot` 清理路徑，實作乾淨小巧 | 跨網站彈窗（如跨站 OAuth `postMessage`）須待 `S1` 完成才可跨行程通訊（於 `docs/limitations.md` 明記） |
| **B** | **彈出視窗導覽至跨網站時暫時不換 process** | 跨網站彈窗可暫時存取 `opener` | 嚴重破壞 M2 Site Isolation 與 `ProcessLock`，不可行 |

**對照 Chromium**：Chromium 跨網站導覽必換 renderer process，但在 `S1` 階段透過 `RenderFrameProxy`（`RemoteDOMWindow`）維繫跨 process `opener`；在引入 `RemoteFrame` 前維持 process swap 隔離是唯一安全做法。定了 **A**（已決定的事項第 3 條）。

---

### 決策 4：別的分頁的 frame 發起導覽（跨分頁 `BeginNavigation`）的發起者驗證

同一個共用 renderer 裡，分頁 A 呼叫 `w.location = '/next'`（或新視窗剛開好時的首次導覽，發起者是分頁 A 的 opener frame；或彈出視窗設 `opener.location`）時，Browser 在分頁 B 收到 `BeginNavigation`，而 `initiator` 不在分頁 B 的 `FrameTree` 裡。

| 選項 | 做法 | 優點 | 缺點 |
| --- | --- | --- | --- |
| **A（建議，沿用舊 `0131` 的 I1）** | **`WebContents` 暫存 `InitiatedElsewhere`，由外層 `BrowserView` 在同一 `RenderProcessHost` 的分頁集合（`hosts.tabs_of(renderer_id)`）裡以 `LocalFrameToken` 查回 Browser 權威的 `InitiatorState { origin, sandbox }`**；找不到（發起者剛關掉）則送 `NavigationDropped`，屬於別的 renderer 才判 `BadMessageReason::NavigationByUnknownFrame` | 維持 100% 由 Browser 依單一 frame 決定 origin 與 sandbox，即使同 process 嵌著跨站 iframe 也無法冒用；直接利用 `R1` 已實作的 `hosts.tabs_of` 與永不重用的 `LocalFrameToken` | `WebContents` 多一組 `take_initiated_elsewhere` / `initiator_state` / `begin_initiated_elsewhere`（約 60 行） |
| **B** | **由 renderer 在 `BeginNavigation` 附帶 `initiator_origin`，Browser 只檢查它是否合於 process 鎖** | 少寫跨分頁查詢 | 在 OOPIF 前同 process 內嵌的跨站 iframe origin 無法被 process 鎖區分，被攻破的 renderer 可冒用它嵌的任何網站 |

**對照 Chromium**：Chromium 由 `RenderFrameHostImpl::FromFrameToken(process_id, initiator_frame_token)` 在同一 process 的所有 frame 查回 `InitiatorNavigationState`（origin + sandbox），找不到不算壞訊息；選項 A 與 Chromium 語意與安全強度完全一致。定了 **A**（已決定的事項第 4 條）。

---

### 決策 5：Popup Blocker 策略、自動化開關與擋下時的呈現

| 選項 | 做法 | 優點 | 缺點 |
| --- | --- | --- | --- |
| **A（建議，沿用舊 `0131` 的 N1）** | **Browser 依 `opens_windows && (user_gesture || flags.automation)` 決定放行與否；擋下時靜默回傳 `Blocked`（`window.open` 回 `null`，本階段不做網址列提示圖示）；放行後 renderer 呼叫既有 `frame::consume_activation` 消耗整頁 transient user activation**；無分頁列的嵌入者（如 `headless`）維持 `opens_windows = false` 一律擋下 | 對齊 Chrome 與 wptrunner 預設設定（`default_content_setting_values.popups: 1`），自動化／WPT 不被 popup blocker 卡死，同時 `browser`/`shell` 測試可開 `automation: false` 完整測試 popup blocker 與消耗 activation；不把額外瀏覽器 UI 混進本 RFC | 一般視窗使用者看到 popup 被擋時暫無網址列圖示可手動放行（記於 `docs/limitations.md` 並留作「之後的可能」） |
| **B** | **在本 RFC 一併實作網址列「已封鎖彈出視窗」圖示與點擊重開 UI（`PopupBlockerTabHelper`）** | 一般視窗被擋時有可視提示 | 額外增加 `ui`/`chrome`/`shell` 視窗層繪製與情境測試，偏離 M3 核心平台交付主軸 |

**對照 Chromium**：Chromium 的 `CreateNewWindow` 由 renderer 上報 user activation（`UpdateUserActivationState`），Browser 執行 popup blocker 檢查並於 wptrunner 透過 content setting 關閉封鎖，擋下時回 `kBlocked`（`window.open` 回 `null`）。定了 **A**（已決定的事項第 5 條；選項 B 另排入路線圖 **`W3`**）。

---

### 其他已對齊的實作細節（無歧義、詳見 `details.md`）

- **初始 `about:blank` 的 `document.title`**：將「上次送出的標題」改存在 local root（而非 `DocumentLoader`），使停留於初始 `about:blank` 的新視窗呼叫 `w.document.title = ...` 也能正常更新分頁標題（一併修掉舊 `0131` 遺留的小限制）。
- **`window.open` 網址符合 `about:blank` 時不重複導覽**：對齊 HTML 與 WPT `initial-empty-document/load-pageshow-events-window-open.html`，`url` 為空或符合 `about:blank` 時停留於初始空白文件，不送額外 `BeginNavigation`。
- **具名查找與 `Page::related_group`**：在 `dom_js` 的 `Page` 層維護同組關聯頁（opener 與其開出的視窗同組），`choose a navigable` 先找本頁 frame tree、再依序找同組其他頁的頂層 `window.name` 與子 frame `name`，並立即跳過已呼叫 `window.close()` 標記 `closing` 的視窗（對齊 HTML 與 WPT `close-method.window.js`）；帶有 `noopener` 時仍先執行具名查找，且命中特殊關鍵字目標（`""`、`_self`、`_parent`、`_top`）時忽略 `noopener` 照常回傳既有 `Window`（命中具名分頁則回傳 `null`，對齊 WPT `window-open-noopener.html`）。
- **`testharness` 結果分 local root**：將 `ScriptEngine::take_harness_results` 移至 `EngineLocalRoot::take_harness_results`，避免多頁共用時結果送錯分頁。
- **`AutomationSession` 分頁關閉結算與 `machopodriver` 自關彈窗處理**：當頁面在 `click` handler 裡呼叫 `window.close()` 關閉自己時，分頁消失不會再有 `InputEventAck`，`AutomationSession` 偵測分頁移除即結算其 `input_handled` 等待；此外 `crates/driver/src/session.rs` 在彈出視窗於 `Target.attachToTarget`、`Page.enable`、`Page.setLifecycleEventsEnabled` 或 `Target.activateTarget` 期間已自行關閉時，將 CDP 錯誤轉為 WebDriver 404 `no such window`（而非 500 `unknown error`），使 `wptrunner` 的 `close_old_windows()` 正常收斂。

### 測試

- **單元／整合測試**：
  - `dom` / `dom_api` / `dom_js`：`window.open` features tokenizer、無效 URL 拋 `SyntaxError`、`opener` 跨導覽維持與設 `null`、`window.name` 跨導覽保留（含子 frame 連續導覽兩次與頂層換 renderer）、具名查找（頂層與子 frame）、`close()` 權限檢查（script 開啟或單一 history entry）與 `closed` 立即生效、消耗 transient user activation。
  - `browser`：`CreateNewWindow` 同步流程、`allow-popups` bad message、popup blocker（無啟動／無分頁列擋下、automation 放行）、`noopener`/`noreferrer` 隔離、`sessionStorage` 複製（`DomStorageContext::clone_namespace`）、初始 `about:blank` 專屬 `initial_loader` 允許 `fetch()`/`document.cookie`、跨網站 iframe 呼叫 `window.open` 守住 `ProcessLock`、`InitiatedElsewhere` 跨分頁導覽核對（含不存在與跨 renderer 壞訊息）、`RequestClose` 與 `DidChangeName` / `CommitNavigation.frame_name`。
  - `shell`（`browser_view` + 雙模式）：同網站 `window.open` 共用 renderer 與 `opener` 雙向互動、`noopener` 獨立行程與 storage、同名重用分頁、`window.name` 跨換行程保留、script 呼叫 `window.close()` 關閉分頁與使用者關分頁後對方看到 `closed == true` / `opener == null`、寫入初始 `about:blank` 立即繪製與更新標題。
- **情境與 WPT / wdspec**：
  - 更新 `resources/demo.html`（`about:demo` 新增 `window.open` 示範按鈕）與 `tests/scenarios/demo-script.txt`，於 `tests/scenarios/` 新增 `window-open.txt`（使用 `navigate-site`），並跑 `scripts/test.py scenarios` 與視窗層 `--window` 確認截圖。
  - 跑過並更新受影響的 WPT 目錄（`url/failure.html`、`webstorage/`、`html/browsers/sandboxing/`、`html/browsers/browsing-the-web/initial-empty-document/`、`html/browsers/windows/browsing-context-names/`、`html/browsers/the-window-object/`、`html/user-activation/` 等）與 wdspec 視窗相關測試。
- **Mutation test 與靜態檢查**：
  - 每階段結束撰寫並跑通 `mutants-1.toml`、`mutants-2.toml`（100% 抓到）；跑全套 `cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo test --workspace` 與 `python scripts/sanity.py` 全 7 項。

### 分階段

本 RFC 規模為 **M**，拆成 2 個各自編譯通過、可獨立審核與驗證的階段：

1. **第 1 段：同步 `CreateNewWindow`、初始 `about:blank`（含 `initial_loader`）、`window.open` / `opener` / `window.name`、跨分頁導覽發起者與 `sessionStorage` 複製**
   - 範圍：`protocol`（`CreateNewWindow` / `NewWindowCreated` / `CreateNewWindowReply`、`DidChangeName`、`CommitNavigation.frame_name`）、`browser`（`DomStorageContext::clone_namespace`、`FrameTree` 的 `name` 與 `set_initial_origin`、`WebContents` 的 `create_new_window` / `new_window_in` / `initial_loader` / 跨站 iframe `ProcessLock` 保護 / `InitiatedElsewhere`）、`dom` / `dom_api` / `dom_js`（`window.open` + features tokenizer、`opener`、`window.name`、消耗 user activation、同步建 `PageId` + `LocalRoot` + 初始空白文件、`EngineLocalRoot::take_harness_results`）、`renderer`（`sync_call_of` + `pending_opened_roots`、`show_initial_document` + `initial_loader`、`DidChangeName`、初始頁標題同步）、`shell`（`TabFactory::create_window`、`BrowserView::open_window` / `begin_initiated_elsewhere`）。
   - 交付：同網站與 `noopener` 開窗、`opener`、`window.name`、`sessionStorage` 複製、初始空白頁 `fetch`/`cookie`/繪圖、popup blocker 與跨分頁導覽全套單元／整合／mutation test 通過。
2. **第 2 段：具名查找、連結 `target` / `rel=opener` 統一、`window.close()` / `closed`、情境與 WPT / wdspec 驗收**
   - 範圍：`protocol`（`RequestClose`）、`dom` / `dom_api` / `dom_js`（`Page` 關聯組與具名查找、連結改走 `CreateNewWindow` 與 `rel=opener`、`window.close()` / `closed` / `script_closable`、`destroy_local_root` 標記 `closed` 與清 `opener`）、`browser` / `shell`（`RequestClose` 關分頁、`AutomationSession` 分頁關閉結算待回輸入、`about:demo` 與 `window-open` 情境 + `--window` 截圖）、WPT 與 wdspec 驗收、mutation test，以及更新 `docs/limitations.md`、`docs/architecture.md`、`docs/test-gaps.md` 與相關 crate README。
   - 交付：完整 `W1` 驗收收尾並準備 fast-forward merge 回 `main`。

## 缺點

- **同步 IPC 阻塞**：`CreateNewWindow` 須在 renderer main thread 同步等待 Browser UI thread 回覆（與 Chromium 相同）；若 UI thread 忙碌，開窗呼叫會短暫等待。
- **跨網站彈窗尚未連通**：在 M4 `S1` 實作 `RemoteDOMWindow` 前，跨網站彈出視窗與跨網站 iframe 呼叫 `window.open` 仍無法維持 `opener` 連線（跨站 OAuth 彈窗 `postMessage` 需等 `S1`）。
- **共用行程的崩潰半徑擴大**：同網站開出的彈出視窗與 opener 共住同一 `RenderProcessHost`，其中一頁崩潰或送出壞訊息會連帶使同組分頁顯示 sad tab（此為同站同步腳本存取的必然行為，與 Chrome 一致）。

## 理由和其他做法

各子問題的替代做法、權衡與不選理由已列於上面「詳細設計」決策 1 至 5 的比較表。若不做 `W1`，所有呼叫 `window.open` 的網站皆直接拋錯失敗，且無法推進 `W2`（COOP）與 `S1`（跨站遠端 window）。

## 先例

- **Chromium / Blink**：`FrameHost::CreateNewWindow`（`[Sync]`）、`RenderFrameHostImpl::CreateNewWindow` / `ShowCreatedWindow` / `FromFrameToken`、`WebContentsDelegate::AddNewContents` / `CloseContents`、`LocalMainFrameHost::RequestClose`、`FrameReplicationState::name`、`SessionStorageNamespaceImpl::CloneFrom`、`blink::Page::RelatedPages`、`DOMWindow::open` / `close`、`LocalFrame::ConsumeTransientUserActivation`。
- **machopo 內部**：[RFC 0135](../0135-oopif-roadmap/README.md) 路線圖、[RFC 0136](../0136-multi-local-root-foundation/README.md) `R1` 底座，以及封存的 [RFC 0131](../0131-window-open/README.md)（`0131` 分支 `5eed93d7`）實戰紀錄（詳見 `details.md`）。

## 已決定的事項

1. **同步 `CreateNewWindow` 並於回覆附帶初始 `about:blank` 專屬 `initial_loader`（決策 1：A）**（2026-11-30，使用者決定）：`RendererHostMsg::CreateNewWindow` 採 `sync_call_of(Some(local_root), ...)` 同步呼叫，`CreateNewWindowReply::Created` 帶回 `R1` 三身分（`PageToken`、`LocalFrameToken`、`DevToolsFrameToken`）、`FrameSinkId`、`VisualProperties`、`hidden`/`focused` 與 Browser 以初始 origin 預先登記的 `initial_loader: u64`；renderer 在 `RenderFrames` 記下該 loader，直到後續 `CommitNavigation` 或銷毀時替換。理由：對齊 Chromium `[Sync] FrameHost::CreateNewWindow` 與預配 `URLLoaderFactory`，使停留於初始空白頁的 `w.fetch()`、`w.document.cookie`、`w.URL.createObjectURL()` 全數通過 IO thread 檢查。不選省略 `initial_loader`（B：初始空白頁網路與 cookie 呼叫直接失敗並卡住相關 WPT）。
2. **跨網站 `<iframe>` 呼叫 `window.open` 時嚴守 `ProcessLock`，不相容退回跨站隔離路徑（決策 2：A）**（2026-11-30，使用者決定）：`create_new_window` 算出新視窗初始 origin 的 `SiteInfo` 後，以 `site_info::allows(host.site_info(), initial_site)` 檢查；若為 `false`（OOPIF 啟用前跨網站 iframe 試圖開出他站頂層頁），不進入同 host 路徑而改走跨站隔離（Browser 開獨立 host 導覽並回傳 `Ignored`，`window.open` 回 `null`）。理由：100% 守住 M2 `ProcessLock` 安全紅線，避免 `ProcessLockMismatch` 誤殺，且 OOPIF 啟用後自動轉正、零返工。不選放寬 `ProcessLock`（B：破開隔離邊界）或強制改為 opaque origin（C：不符規範且呼叫方立即拋 `SecurityError`）。
3. **同 process 彈出視窗跨網站導覽照常換行程、留在同 `BrowsingInstance`，遠端 window 代理留待 `S1`（決策 3：A）**（2026-11-30，使用者決定）：跨網站 commit 換新 `RenderProcessHost` 但留在同一個 `BrowsingInstance`，舊 renderer 正常走 `R1` 的 `DestroyLocalRoot`（舊 window 變為 `closed == true`、新行程 `opener` 為 `null`），並以 `CommitNavigation.frame_name` 跨行程保留 `window.name`。理由：遵守 RFC 0135 決策 1、5，不寫 top-level 特化遠端代理，統一交由 `S1` 與遠端 `<iframe>` 共用 `RemoteDOMWindow`。不選跨站暫不換行程（B：違反 Site Isolation）。
4. **跨分頁 `BeginNavigation` 採 `InitiatedElsewhere` 由外層查回 Browser 權威 `InitiatorState`（決策 4：A）**（2026-11-30，使用者決定）：`WebContents` 在本分頁 `FrameTree` 找不到 `initiator` 時暫存 `InitiatedElsewhere`，由 `BrowserView` 在其他分頁中依 `LocalFrameToken` 查找：同 renderer 則帶 Browser 端 `InitiatorState { origin, sandbox }` 繼續導覽；別的 renderer 判 `BadMessageReason::NavigationByUnknownFrame`；都找不到（發起者剛關）回 `NavigationDropped`。理由：與 Chromium `RenderFrameHostImpl::FromFrameToken` 一致，即使同 process 嵌著跨站 iframe 也無法偽造發起者 origin 或 sandbox。不選由 renderer 自報 `initiator_origin`（B：OOPIF 前無法區分同 process 內嵌跨站 iframe 且不能信任自報 sandbox）。
5. **Popup Blocker 採 Browser 端 `opens_windows && (user_gesture || flags.automation)`，擋下靜默回 `null`，提示與重開 UI 另排入路線圖 `W3`（決策 5：A）**（2026-11-30，使用者決定）：放行條件對齊 Chrome 與 wptrunner 預設（無分頁列嵌入者 `opens_windows = false` 一律擋下），放行後 renderer 呼叫 `consume_activation` 消耗 transient user activation；本 RFC 擋下時靜默回 `Blocked`（`window.open` 回 `null`），網址列提示圖示與手動放行／權限設定 UI 依使用者要求補列至 [RFC 0135 路線圖](../0135-oopif-roadmap/roadmap.md) 的可選項目 **`W3`**。理由：讓 `W1` 專注於核心 Web Platform 交付，不把 Horizontal／Sidebar 兩套視窗 UI 與浮動泡泡混進同一張 RFC，且未來補上 `W3` 零返工。不選併入本 RFC（B：拉大範圍並牽動視窗層兩套版面與新浮動元件）。
6. **`RequestClose` 呼叫 `BrowserView::close(tab)`，關閉最後一個分頁時一併關閉視窗（第 2 段決策 1：A）**（2026-11-30，使用者決定）：`BrowserView::on_renderer_message` 收到 `RendererHostMsg::RequestClose`（由 `WebContents::take_close_requested` 取出）後，統一呼叫 `self.close(tab)`；若為最後一個分頁則照 `TabStripModel` 既有規則設 `close_requested = true` 並關閉視窗。理由：與 Chromium `Browser::CloseContents` → `TabStripModel::CloseWebContentsAt` 完全一致，且零額外狀態機。不選最後一頁改開空白頁或略過（B：不符瀏覽器慣例且造成關閉行為不一致）。
7. **更新受影響的既有 WPT／wdspec 預期，並新增 `browsing-context-names/` 與 `the-window-object/` 相關測試至 `tests/wpt/include.txt`（第 2 段決策 2：A）**（2026-11-30，使用者決定）：完整重跑並清理既有受 `window.open` 影響的 WPT 與 wdspec 預期檔，同時將 `html/browsers/windows/browsing-context-names/` 與 `html/browsers/the-window-object/` 的 `window.open`/`opener`/`name`/`closed` 核心測試納管進 `include.txt`。理由：立即把同網站 `window.open`、具名查找、`window.name`、`closed` 與 `noopener`/`noreferrer` tokenizer 納入每日 CI 回歸防護。不選只更新舊檔不加新測試（B：缺少具名查找與開窗規格測試覆蓋）。
8. **情境驗收同時跑 headless 與真實視窗模式（`scripts/test.py scenarios --window demo-script window-open`）並人工檢查截圖（第 2 段決策 3：A）**（2026-11-30，使用者決定）：除更新 `resources/demo.html`、`tests/scenarios/demo-script.txt` 並新增 `tests/scenarios/window-open.txt` 在無視窗模式通過外，實際啟動 winit/wgpu 真實視窗執行兩份情境並檢視截圖確認分頁列標題與頁面渲染。理由：直接驗證分頁列新增、切換、關閉與 `window.open` 畫面在真實視窗下的正確性。不選跳過真實視窗確認（B：無法目視確認視窗層分頁列與初始空白頁標題顯示）。

## 待決定

沒有（已決定的事項第 1 至 8 條）。

## 之後的可能

- **`W2`**（`Cross-Origin-Opener-Policy`：COOP 換 `BrowsingInstance`、斷開 `opener`、清除跨組 `window.name` 與重估同站一般分頁是否共用 process）。
- **`W3`**（已排入 [RFC 0135 路線圖](../0135-oopif-roadmap/roadmap.md) 可選項目：popup blocker 擋下時的網址列提示圖示、被擋清單點擊重開與 per-origin 允許設定，對應 Chromium `PopupBlockerTabHelper`）。
- **`S1`**（跨網站 `window.open` 的 `RemoteDOMWindow` / `RemoteWindowProxy`、跨 process `postMessage` 與 `MessagePort`）。
- 獨立 OS 視窗與 `window.open` `features` 的幾何尺寸支援。
