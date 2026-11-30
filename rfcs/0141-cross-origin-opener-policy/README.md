# RFC 0141：`Cross-Origin-Opener-Policy` 和換 `BrowsingInstance`

- 開始日期：2026-11-30
- 狀態：✅ 已完成：2026-11-30
- 進度和驗收：`progress.md`
- 細節：`details.md`

[RFC 0135](../0135-oopif-roadmap/README.md) 路線圖的 **`W2`**，接在 `W1`（[RFC 0139](../0139-same-site-window-open/README.md)，同網站的 `window.open`）之後。

## 摘要

照 Chrome：Browser 讀最上層文件的回應（redirect 的也算）的 `Cross-Origin-Opener-Policy`。值有 `unsafe-none`、`same-origin-allow-popups`、`same-origin`、`noopener-allow-popups`，只在 secure context 有作用。每個回應都和現在的文件比一次（Chromium 的 `ShouldSwapBrowsingInstanceForCrossOriginOpenerPolicy`），有一步不相容，這次導覽就換一個新的 `BrowsingInstance`：

- 新的 `SiteInstance` 和 renderer；
- 斷開兩邊的 `opener`，舊的那一邊的 window 變成 `closed`；
- 清掉 `window.name`。

錯誤頁當成 `unsafe-none`、opaque 的 origin 比。Browser 發起的跨網站導覽（網址列、`--automation`）也換，照 Chrome 的 security swap，但不清名字。彈出視窗的初始空白文件繼承 opener 的最上層文件的 COOP（同 origin 時），blob URL 的文件帶著做出它的文件的 COOP。帶 sandbox 旗標的彈出視窗導覽到有 COOP 的文件、或經過這樣的 redirect 時，擋下來顯示錯誤頁；`same-origin` 頁面裡別的 origin 的 frame 開的視窗一律沒有 opener、沒有名字。不做回報（沒有 Reporting API）。重新看了 RFC 0124 留下的兩條：同網站的一般分頁維持不共用 process，`--single-process` 時照樣換一組新的 thread。

## 動機

現況（2026-11-30，`main` `919aea3c`；盤點見 `details.md` 的「現況」）：

1. **不讀 `Cross-Origin-Opener-Policy`**：送 `same-origin` 的頁面，仍然拿得到開它的跨源頁面（或它開的跨源彈出視窗）的 window。COOP 是網站用來防 XS-Leaks、`window.opener` 釣魚的手段。
2. **一個分頁從頭到尾一個 `BrowsingInstance`**：只有開分頁時建新的（`WebContents::new`），沒有任何導覽會換。所以沒有「把一個分頁從它的 group 裡拉出來」的路，COOP 和 Chrome 的其他換法都要它。
3. **路線圖的 `X`（COEP、`crossOriginIsolated`、`SharedArrayBuffer`）要 COOP**：cross-origin isolated 要 `same-origin` 的 COOP 加上 COEP。
4. **RFC 0124 的已決定的事項第 10、11 條**說等 renderer 能裝好幾個分頁時（`W1` 做到了）再看：同網站的一般分頁要不要共用 process，以及 `--single-process` 時怎麼換。

**目標**

1. **解析**：照 Chromium 的 `ParseCrossOriginOpenerPolicy`，用 `sfv` crate（RFC 0140 的已決定的事項第 2 條）把 header 解析成 structured field 的 item，值是 token。
   - 值：`unsafe-none`、`same-origin-allow-popups`、`same-origin`、`noopener-allow-popups`。其他的、parse 不了的，當成沒有（`unsafe-none`）。
   - 只有 potentially trustworthy 的網址、最上層 frame 的回應才算數，其他的當成 `unsafe-none`（Chromium 的 `SanitizeCoopHeaders`）。
2. **記住**：Browser 記住每個最上層文件的 COOP 和 origin。彈出視窗的初始空白文件繼承 opener 的最上層文件的 COOP，前提是 opener 和它的最上層文件同 origin（HTML 的「create a new browsing context and document」）。 blob URL 的文件帶著做出它的文件的 COOP（Chromium 的 blob URL 的 policy container）。
3. **判斷要不要換**：最上層 frame 導覽時，redirect 的每一步和最後的回應，都照 Chromium 的表和「現在的」比一次，比完之後「現在的」換成這個回應的 COOP 和 origin。有一步要換，這次導覽就換（表在 `details.md` 的「要不要換 `BrowsingInstance`」）。
4. **換 `BrowsingInstance`**：
   - commit 時用一個新的 `BrowsingInstanceId`，所以一定是新的 `SiteInstance` 和 renderer。
   - 舊的 local root 照現在換 renderer 的路放掉：和 opener 或它開的彈出視窗共用 renderer 時，對方看到的 `opener` 變成 `null`、`closed` 變成 `true`。
   - 清掉分頁的 `window.name`（Chromium 的 `kCoopSwap` 的 `ShouldClearWindowName`）。
5. **Browser 發起的跨網站導覽也換**（已決定的事項第 2 條，Chromium 的 `kSecuritySwap`）：主 frame、網址列或 `--automation` 的導覽（WebDriver 的 Navigate To、CDP 的 `Page.navigate`）、和現在的文件不同網站、分頁已經 commit 過真正的文件、目的地不是 `data:` 和 `file:`。上一頁下一頁、重新整理不換。名字不清。
6. **帶 sandbox 旗標的彈出視窗**：導覽到 COOP 不是 `unsafe-none` 的文件，或經過這樣的 redirect 時，擋下來顯示錯誤頁，並且照樣換（Chromium 的 `SanitizeResponse`，redirect 時也呼叫）。`same-origin` 的頁面裡別的 origin 的文件（它的跨源 iframe）開的視窗，一律沒有 opener、沒有名字（HTML 的 rules for choosing a navigable；Chromium 的 `CoopSuppressOpener`）。
7. **WPT**：納管 `html/cross-origin-opener-policy/` 的最上層和 `historical/`、`tentative/noopener/`。

**不在範圍內**

- `same-origin-plus-COEP` 和 cross-origin isolated：路線圖的 `X`。這份把有 COEP 的回應當成 `same-origin`。
- 跨網站的彈出視窗留著 `opener`：要跨 process 的 `RemoteDOMWindow`，是路線圖的 `S1`。WPT 的 `popup-*-with-cross-origin` 有幾種期望「preserved」，要等 `S1`。
- WPT 要的、machopo 還沒有的：`BroadcastChannel`（7 份）、service worker（1 份）、CSP 的 `sandbox`。這些記成預期的失敗。
- COOP 的回報（`Cross-Origin-Opener-Policy-Report-Only`、`report-to`）：不做（已決定的事項第 1 條）。`-Report-Only` 不讀，`report-to` 參數不看，WPT 的 `reporting/` 不納管。

要解決的 `docs/limitations.md` 的限制：無。現在的限制沒有寫到 COOP；做完之後新增這份留下的限制。

## 設計概要

網頁的作者看到的和 Chrome 一樣：

```
https://a.example/        （沒有 COOP）
  w = window.open("https://a.example/coop.html")
                          （coop.html 送 Cross-Origin-Opener-Policy: same-origin）
  w.closed                // true：彈出視窗換到別的 group 去了
// 彈出視窗裡：
  window.opener           // null
  window.name             // ""
```

- **`same-origin-allow-popups`**：頁面開的、沒有 COOP 的彈出視窗留在同一個 group，`opener` 照樣有；開它的頁面不是同 origin 時，它自己和開它的頁面分開。
- **`noopener-allow-popups`**：它自己一定和開它的頁面分開，同 origin 的也一樣；它開的、沒有 COOP 的彈出視窗留著。
- **`http:` 的頁面送的 COOP**：沒有作用（不是 secure context），`localhost` 除外。
- **帶 sandbox 旗標的彈出視窗**（例如 `<iframe sandbox="allow-popups allow-scripts">` 開的）：導覽到送 COOP 的頁面時，看到錯誤頁。

## 詳細設計

### `net`：解析

新的模組 `net::cross_origin_opener_policy`：

- 從 response 的 header 讀出 `CrossOriginOpenerPolicy`：`UnsafeNone`、`SameOriginAllowPopups`、`SameOrigin`、`NoopenerAllowPopups`，對應 Chromium 的 `CrossOriginOpenerPolicyValue`。
- 幾個 header 照 Chromium 的 `GetNormalizedHeader` 用 `", "` 接起來，會變成 list，不是 item，所以當成沒有。
- 判斷是不是 potentially trustworthy 的那段，和 `cookie_util::is_potentially_trustworthy` 共用。

### Browser：記住

- **文件的 COOP**：記在 frame tree 的節點上（`FrameTree::opener_policy`；Chromium 的 `RenderFrameHostImpl::cross_origin_opener_policy`，在 policy container 裡），子 frame 的一律是 `unsafe-none`。
  - 回應的 COOP 由 `CommittedDocument` 帶著，`commit` 時交給 `FrameTree::committing`，renderer 回報 commit 了（`did_commit`）才是節點的，和 origin、sandbox 旗標一樣。
  - 初始的空白文件、Browser 自己的頁面、錯誤頁、blob 的文件是 `unsafe-none`。renderer 換掉或當掉之後節點重來，也是 `unsafe-none`。
- **彈出視窗**：`create_new_window` 時，opener 的文件和它的最上層文件同 origin，就把最上層文件的 COOP 放進 `NewWindowParams`；`new_window_in` 交給 `FrameTree::set_initial_origin`，彈出視窗的初始空白文件就帶著它。
- **blob URL**：Browser 的 loader 表記著每份文件的 COOP（子 frame 的，和最上層文件同 origin 時是最上層文件的，否則沒有：Chromium 的「Set embedded documents' cross-origin-opener-policy from their top level」）；`RegisterBlobUrl` 把做出 URL 的文件的 COOP 和 URL 一起記在 `net` 的 blob 表；最上層的導覽到 blob URL 時，在開始時查出來，當成那份文件的 COOP 比、記住。

### Browser：判斷

- **一次導覽的狀態**：`NavigationRequest` 帶著「現在的」COOP 和 origin，起點是分頁現在的文件的，加上「從初始的空白文件導覽」的旗標（`committed_real_load` 是 false 的時候），以及「要換」。對應 Chromium 的 `CrossOriginOpenerPolicyStatus`。
- **每一步**：`on_navigation_redirected` 用 `RedirectInfo` 的 `ResponseHead`，`commit_response` 用最後的回應，各比一次，比完更新「現在的」。
- **只看主 frame**：子 frame 的導覽不比。
- **沒有回應的 commit**：
  - 錯誤頁（載入失敗的、被擋下的）當成 `unsafe-none`、新的 opaque origin 比，照 Chromium 的 `ComputePoliciesToCommitForError` 和用 `url::Origin()` 的 `EnforceCOOP`：現在的文件有 COOP，或 redirect 有一步要換，錯誤頁就在新的 `BrowsingInstance`。
  - blob 的文件當成 `unsafe-none` 比（Chromium 把 blob 的文件的 COOP 預設成 `unsafe-none`）。
  - Browser 自己的 `about:` 頁面（`about:blank`、`about:srcdoc`、machopo 自己的頁面）不比，`NavigationRequest` 不帶狀態。Chromium 拿它們從發起的一方繼承的 COOP 比；發起的是現在的文件時兩邊一樣、結果相同，不同的只有別的視窗叫它導覽到 `about:blank` 的時候。
- **sandbox 旗標**：最後的回應的 COOP 不是 `unsafe-none`，而且這次 commit 的 sandbox 旗標（彈出視窗從 opener 繼承的）不是空的，就 commit 錯誤頁，並且照樣換。錯誤是 `ERR_BLOCKED_BY_RESPONSE`，原因是新的 `BlockedByResponseReason::CoopSandboxedIframeCannotNavigateToCoopPage`：描述的後綴照 Blink 是 `SandboxedIFrameCannotNavigateToOriginIsolatedPage`，DevTools 的 `Network.BlockedReason` 是 `coop-sandboxed-iframe-cannot-navigate-to-coop-page`。
- **redirect 時也擋**：redirect 的回應的 COOP 不是 `unsafe-none`、sandbox 旗標不是空的，就不跟 redirect，當成載入失敗（同一個原因），錯誤頁照載入失敗的路 commit（等 cancellation window 結束）。
- **`same-origin` 頁面裡別的 origin 的 frame 開的視窗**：`create_new_window` 時最上層文件是 `same-origin`、opener 的文件不是它的 origin，就當成 noopener、名字清掉（Chromium 的 `CoopSuppressOpener` 和 `params->frame_name.clear()`）。renderer 那一側用名字找到已經開著的視窗時，不經過 Browser，照樣導覽它。

### Browser：換

- `WebContents::commit` 拿到「要換」時：
  - 用 `BrowsingInstanceId::new()` 找 renderer。`instance_for` 照 `BrowsingInstance` 找，所以一定找不到，`needs_swap` 是 true。
  - `replace_renderer` 改成收一個 `BrowsingInstanceId`：換的時候是新的，其他時候照舊。
- **舊的 local root**：照 `release_local_root` 放掉。
  - 和別的分頁共用 renderer 時，送 `DestroyLocalRoot`。renderer 那一邊的 `clear_openers_to` 已經會把兩邊的 `opener` 清掉，對方的 `closed` 變成 true。
  - 沒有共用時，整個 renderer 結束。
- **`window.name`**：commit 之前清掉根節點的名字，新的 renderer 收到空的 `frame_name`。
- **Browser 發起的跨網站導覽**（已決定的事項第 2 條）：`WebContents::commit` 也在這時拿到「要換」，走同一條路，只是不清名字（Chromium 的 `kSecuritySwap` 的 `ShouldClearWindowName()` 是 false）。條件照 Chromium 的 `ShouldSwapBrowsingInstancesForNavigation` 和 `IsBrowsingInstanceSwapAllowedForPageTransition`：
  - 主 frame，導覽是 Browser 發起的（網址列、`--automation`），不是上一頁下一頁、重新整理；
  - 目的地和分頁現在的文件不同網站（`SiteInfo` 不同），不是 `data:`、`file:`；
  - 分頁已經 commit 過真正的文件（`committed_real_load`），新分頁的第一次導覽不換。

### Protocol

不用新的訊息：換 `BrowsingInstance` 對 renderer 來說就是換 renderer，走現有的 `CreateLocalRoot`、`DestroyLocalRoot`、`CommitNavigation`。

### 測試

- **Rust 的測試**：
  - `net`：解析（四種值、大小寫、參數、壞的、好幾個 header、`http:`）。
  - `browser`：
    - Chromium 的表的每一格。
    - redirect 的每一步：中間一步要換，最後不換，也要換。
    - 彈出視窗的初始文件繼承 COOP、opener 不同 origin 時不繼承。
    - sandbox 旗標擋下來。
    - 換了之後 `BrowsingInstanceId` 和 renderer 是新的、名字清掉、opener 那一邊看到 `closed`。
    - Browser 發起的跨網站導覽換、名字留著；同網站的、renderer 發起的、上一頁下一頁、重新整理、新分頁的第一次導覽不換。
- **WPT**：目標第 7 點的目錄；不在範圍內的那幾類記成預期的失敗。
- **情境：沒有**。COOP 只在 secure context 有作用，情境的伺服器是 `.test` 的 HTTP（`a.test` 不是 potentially trustworthy），碰不到。renderer 那一側看得到的（`closed`、`opener`、名字）由 WPT 的 https 測試守，Browser 這一側的由 `browser` 的整合測試守。
- 新的行為都跑 mutation test。

### 分階段

兩段，都做完了（`progress.md`）：

1. 解析、記住（包括彈出視窗的繼承）、判斷（表、redirect、sandbox 擋下）。
2. 換 `BrowsingInstance`（新的 `SiteInstance` 和 renderer、斷開 `opener`、清名字），和 Browser 發起的跨網站導覽的換；WPT。WPT 找到的三件（`same-origin` 頁面裡別的 origin 的 frame 開的視窗沒有 opener、redirect 時也擋 sandbox 的彈出視窗、blob URL 的文件的 COOP）也在這一段照 Chromium 補上。

## 缺點

- **換 `BrowsingInstance` 一定換 renderer**：同網站的 COOP 頁面也是新的 process，啟動要時間。Chrome 也是新的 `SiteInstance`，process 照它的重用規則（`ProcessReusePolicy::kDefault`，超過 process 數的上限才重用同網站的），machopo 不重用（已決定的事項第 3 條）。
- **上一頁不回到原本的 `BrowsingInstance`**：session history 的 entry 只記 site，不記 `BrowsingInstance`。換了之後按上一頁，是在現在的 `BrowsingInstance` 裡重新判斷；Chromium 的 entry 記著 `SiteInstance`，會回到原本的那個 group。這記成限制。
- **跨網站的彈出視窗**：在 `S1` 之前本來就沒有 `opener`，COOP 對它們看不出差別。
- **網址列的跨網站導覽之後，分頁離開原本的 group**：之後再走回原本的網站時，不再和它開過的彈出視窗共用 renderer。和 Chrome 一樣。

## 理由和其他做法

範圍在路線圖的 `W2`。這份選的在「已決定的事項」，各選項的比較在 `details.md` 的「選項」。

## 先例

**Chromium**（2026-11-30 讀的 main 的原始碼，引文在 `details.md`）：

- 解析：`services/network/public/cpp/cross_origin_opener_policy_parser.cc`。
- 判斷：`content/browser/security/coop/cross_origin_opener_policy_status.cc`（`ShouldSwapBrowsingInstanceForCrossOriginOpenerPolicy`、`EnforceCOOP`、`SanitizeResponse`、`SanitizeCoopHeaders`）。
- 換的種類：`content/browser/renderer_host/browsing_context_group_swap.cc`。
- 什麼時候換：`content/browser/renderer_host/render_frame_host_manager.cc` 的 `ShouldSwapBrowsingInstancesForNavigation`。

**HTML**：「obtain a browsing context to use for a navigation response」「check if COOP values require a browsing context group switch」「create a new browsing context and document」。

照做的：值、解析、表（有一格 Chromium 和 HTML 不同：`noopener-allow-popups` 的頁面導覽到 `unsafe-none` 的、不是從初始的空白文件時，HTML 換、Chromium 不換，照 Chromium；`details.md` 的「要不要換 `BrowsingInstance`」）、redirect 的每一步、sandbox 擋下、彈出視窗的繼承、清名字、Browser 發起的跨網站導覽的換（`kSecuritySwap`）。不做 `kProactiveSwap`（為了 back/forward cache，machopo 沒有）。不照做的：不做回報（已決定的事項第 1 條）；`about:` 頁面不比（「Browser：判斷」）；上一頁不回到原本的 `BrowsingInstance`（「缺點」）。

## 已決定的事項

1. **COOP 的回報這份不做（A）**（2026-11-30，使用者決定）：`Cross-Origin-Opener-Policy-Report-Only` 不讀，`report-to` 參數不看，WPT 的 `reporting/`（50 份）不納管，做完時記進 `docs/limitations.md`。理由：回報不改變頁面能做的事；machopo 沒有 Reporting API，加上它和 COOP 的三種回報，這份會從 S–M 變成 M–L（Reporting API 約 0.5：`Reporting-Endpoints`、照文件記的 endpoint、分批送出和重試、跨源 endpoint 的 CORS preflight、`ReportingObserver`；COOP 的回報約 0.3：report-only 的 virtual browsing context group、navigation report、在 renderer 裡監看跨 group 的存取的 access report）；而 `reporting/` 有 24 份同時送 COEP（要路線圖的 `X`），14 份要跨源或跨網站的 window（跨網站的要 `S1`），現在做只多過 15 到 20 份。COEP 也有自己的回報，`X` 之後和它一起另外開一份。不選這份一起做（B）。
2. **Browser 發起的跨網站導覽也換 `BrowsingInstance`（B）**（2026-11-30，使用者決定）：照 Chromium 的 `kSecuritySwap`，主 frame 的網址列或 `--automation` 的導覽（Chromium 的 `PageHandler::Navigate` 沒給 transition 時是 `Typed`），和現在的文件不同網站、已經 commit 過真正的文件、目的地不是 `data:`、`file:` 時換；上一頁下一頁、重新整理不換；名字不清。理由：和 COOP 走同一條路，只多一個觸發條件；和 Chrome 一致；RFC 0140 記下的差別（一個分頁從頭到尾一個 `BrowsingInstance`，先前沒有 header 的同 origin 文件讓之後的 `?0` 沒有效果）跟著消失。代價：輸入別的網站之後，分頁不再和它開過的彈出視窗同一個 group，之後走回原本的網站時不再和它們共用 renderer；`opener` 本來就在跨網站換 renderer 時斷開，不變。不選只做 COOP 的換（A）；不選再加上 `kProactiveSwap`（C：它是為了 back/forward cache，machopo 沒有）。
3. **同網站的一般分頁維持不共用 process（A）**（2026-11-30，使用者決定；重新看 RFC 0124 的已決定的事項第 10 條，維持 S0）：使用者各自開的分頁（不同的 `BrowsingInstance`）各自一個 renderer；同一個 `BrowsingInstance` 的彈出視窗照 `W1` 和 opener 共用。理由：一個分頁當掉、卡住、吃光記憶體不影響另一個；和 Chromium 的預設一樣（`ProcessReusePolicy::kDefault`，超過 process 數的軟性上限才重用同網站的）；安全上沒有差別（同網站的文件本來就鎖在同一個網站的 process）；不用改。代價：同網站開很多分頁時記憶體多。不選共用（B：省記憶體，但一個分頁卡在 script 裡或當掉時同 process 的一起，和 Chrome 不同）；不選 process 數的上限（C：Chrome 的 `IsProcessLimitReached`，要量記憶體、定上限，和 COOP 無關，需要時另外開一份）。
4. **`--single-process` 時照樣換一組新的 thread（A）**（2026-11-30，使用者決定；重新看 RFC 0124 的已決定的事項第 11 條，維持 I1）：換 `BrowsingInstance`（COOP 的和 Browser 發起的跨網站導覽的）在 Browser 看來就是換 renderer，renderer 是 thread 時（`--single-process`、`cargo test`、沒有平台視窗的情境、reftest）啟動一組新的 thread，舊的那組跑完 `unload` 結束。理由：Browser 這一側只有一條路，大部分的測試跑在 thread 的 renderer 上，測到的就是換的那條路；和 Chromium 的 `--single-process` 在 Browser 這一側一樣。代價：thread 不能從外面結束，舊的那組 500 ms 沒回報時只能叫 V8 停掉 script、放著等它結束（現在就有的限制）。不選同一組 thread 裡換 frame（B：Chromium 在 renderer 那一側的做法；renderer 要能裝好幾個 `BrowsingInstance` 的分頁，Browser 這一側要分兩條路，`--single-process` 本來就沒有隔離，換不到安全上的好處）。

## 待決定

無。

## 之後的可能

- 路線圖的 `X`：`same-origin-plus-COEP`、cross-origin isolated。
- COOP 的回報：和 `X` 的 COEP 的回報共用 Reporting API（`Reporting-Endpoints`、`ReportingObserver`），`X` 之後另外開一份（已決定的事項第 1 條）。
- session history 的 entry 記住 `BrowsingInstance`，上一頁回到原本的 group。
- process 數的上限，超過時重用同網站的 renderer（Chrome 的 `IsProcessLimitReached`，已決定的事項第 3 條不選的 C）。
- 路線圖的 `S1` 之後，跨網站的彈出視窗留著 `opener`，WPT 的 `popup-*-with-cross-origin` 的「preserved」才會通過。
