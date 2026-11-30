# RFC 0141 的細節

## Chromium

2026-11-30 讀的 main（`chromium.googlesource.com`），引文照原文。

### 解析

`services/network/public/cpp/cross_origin_opener_policy_parser.cc` 的 `ParseCrossOriginOpenerPolicy`：

- `Cross-Origin-Opener-Policy` 和 `Cross-Origin-Opener-Policy-Report-Only` 各自 `GetNormalizedHeader`（幾個 header 用 `", "` 接起來），再 `net::structured_headers::ParseItem`。
- item 要是 token：`same-origin`、`same-origin-allow-popups`、`unsafe-none`、`noopener-allow-popups`（`kCoopNoopenerAllowPopups`，預設開）；其他的 token、不是 token、parse 不了，都當成沒有 header（`unsafe-none`）。
- 參數只看 `report-to`，值要是 string：回報的 endpoint。
- `kCrossOriginOpenerPolicy` 預設開；`kCrossOriginOpenerPolicyByDefault`（預設是 `same-origin-allow-popups`）預設關。

`services/network/public/mojom/cross_origin_opener_policy.mojom` 的值：`kUnsafeNone`、`kSameOriginAllowPopups`、`kSameOrigin`、`kSameOriginPlusCoep`（`same-origin` 加上 cross-origin isolated 的 COEP，`AugmentCoopWithCoep`）、`kNoopenerAllowPopups`。

`content/browser/security/coop/cross_origin_opener_policy_status.cc` 的 `SanitizeCoopHeaders`：只有 potentially trustworthy 的網址（「If reservedEnvironment is a non-secure context, then return "unsafe-none"」），而且是最上層的 frame（`IsOutermostMainFrame`）的回應，COOP 才算數；其他的清掉。

### 要不要換 `BrowsingInstance`

`ShouldSwapBrowsingInstanceForCrossOriginOpenerPolicy(initiator_coop, initiator_origin, is_navigation_from_initial_empty_document, destination_coop, destination_origin)`，「initiator」是現在的文件：

| 現在的 \ 回應的 | `unsafe-none` | `same-origin-allow-popups` | `same-origin` | `noopener-allow-popups` |
| --- | --- | --- | --- | --- |
| `unsafe-none` | 不換 | 換 | 換 | 換 |
| `same-origin-allow-popups` | 從初始的空白文件導覽時不換，否則換 | 不同 origin 時換 | 換 | 換 |
| `same-origin` | 換 | 換 | 不同 origin 時換 | 換 |
| `noopener-allow-popups` | 不換 | 換 | 換 | 從初始的空白文件導覽、或不同 origin 時換 |

和 HTML 的「check if COOP values require a browsing context group switch」只差一格：`noopener-allow-popups` 到 `unsafe-none`、不是從初始的空白文件導覽時，HTML 不 match，所以換；Chromium 不換。machopo 照 Chromium。

`CrossOriginOpenerPolicyStatus::EnforceCOOP`：

- 每一個回應（redirect 的也是）都比一次，「Any mismatch in COOP during any step of the redirect chain will result in the whole navigation requiring a BrowsingInstance swap」（`browsing_instance_swap_ |= cross_origin_policy_swap`）；比完之後「現在的」換成這個回應的 COOP、origin 和網址。
- 只看最上層的 frame。

`SanitizeResponse`：帶 sandbox 旗標的彈出視窗（從 opener 繼承來的）導覽到 COOP 不是 `unsafe-none` 的文件時，擋下（`kCoopSandboxedIFrameCannotNavigateToCoopPage`，錯誤頁），並且照樣換 `BrowsingInstance`（「to avoid certain opener+error pages exploits」）。

### 換的種類

`content/browser/renderer_host/browsing_context_group_swap.cc`：

- `kCoopSwap`：`ShouldClearWindowName()` 和 `ShouldClearProxiesOnCommit()` 是 true。
- `kSecuritySwap`、`kProactiveSwap`：兩個都是 false。
- `kClearCrossSiteCrossBrowsingContextGroupWindowName`（跨網站的換也清名字）預設關。

`content/browser/renderer_host/render_frame_host_manager.cc` 的 `ShouldSwapBrowsingInstancesForNavigation`，依序：

- 子 frame、同一份文件裡的導覽、要留在現在的 process 的錯誤頁：不換。
- `coop_swap`：`kCoopSwap`。
- WebUI 進出、view-source、storage partition 不同、動態的 isolated origin……：`kSecuritySwap`。
- 跨網站、不能用發起的一方的 `SiteInstance`（不是 `about:blank`、`about:srcdoc`）、`IsBrowsingInstanceSwapAllowedForPageTransition`（主 frame；不是 `data:`、`file:`；transition 是 `TYPED`、`AUTO_BOOKMARK`、`GENERATED`、`KEYWORD`，也就是網址列、書籤、搜尋）、已經 commit 過：`kSecuritySwap`（「to avoid unneeded process sharing」）。
- 其他的交給 `ShouldProactivelySwapBrowsingInstance`：back/forward cache 開著、主 frame、`BrowsingInstance` 裡沒有別的視窗（`GetRelatedActiveContentsCount() > 1` 時不換）、沒有 `rel=opener`、現在的是 HTTP(S)、會加新的 history entry、不是 reload、頁面能進 back/forward cache：`kProactiveSwap`。

## HTML

`document-sequences.html` 的「create a new browsing context and document」：

> If creator's origin is same origin with creator's relevant settings object's top-level origin, then set document's opener policy to creator's browsing context's top-level browsing context's active document's opener policy.

彈出視窗的初始空白文件因此帶著 opener 的最上層文件的 COOP（同 origin 時），`same-origin-allow-popups` 的頁面開的彈出視窗第一次導覽到 `unsafe-none` 的文件時不換。

`browsers.html` 的「obtain a browsing context to use for a navigation response」：

- 不是最上層的 browsing context：不換。
- COOP 的結果要換（「needs a browsing context group switch」）就換。
- 兩邊不同網站時，下面兩種「optionally」可以換：使用者從瀏覽器的 UI 發起的（「If navigationParams's user involvement is "browser UI", optionally set swapGroup to true」，issue #6356），和 group 裡只有這一個 browsing context 時（「Some implementations swap browsing context groups here for performance reasons」）。
- 換的時候建一個新的最上層 browsing context；帶 sandbox 旗標的，旗標放進新的 browsing context 的 popup sandboxing flag set。

「check if popup COOP values require a browsing context group switch」：回應是 `noopener-allow-popups` 一定換；現在的是 `same-origin-allow-popups` 或 `noopener-allow-popups`、回應是 `unsafe-none` 時不換；兩邊 match 時不換；其他的換。

## 現況

2026-11-30，`main` `919aea3c`（包括 `W1` 的 `3ec49074`、`57edbdcb`）。

- **`BrowsingInstance`**：
  - 只有一個號碼（`BrowsingInstanceId`，`site_instance.rs`），沒有物件，也沒有登記表。分頁的 `BrowsingInstance` 是它的 `SiteInstance` 的。
  - 除了測試，只有 `WebContents::new` 建新的。沒有任何導覽會換，`replace_renderer` 照舊用分頁的 `BrowsingInstance`；當掉之後的 `relaunch` 也一樣。
  - `site_info.rs` 的模組說明寫著「the part of … ShouldSwapBrowsingInstancesForNavigation a tab without openers … needs」，但它只決定同一個 `BrowsingInstance` 裡換不換 process。
- **`WebContents::commit` 怎麼選 renderer**（只有主 frame）：
  1. 選 script engine。
  2. 算 site：`kept_site`（重新整理、或到同一個網址的上一頁下一頁），否則 `SiteInfo::of_document`。
  3. `instance_for(browsing_instance, site, script_engine)`：只找同一個 `BrowsingInstance` 裡鎖在這個 site、還沒結束的 host。
  4. `needs_swap`：找到別的、host 不在了、site 不准、或 script engine 不准。
  5. 要換就 `swap_renderer`，然後是 process 的鎖、`frame_name`、loader、`commit_navigation`。
- **換 renderer**（`replace_renderer`）：
  - 有共用的對象就 `share`、`create_local_root`，沒有就啟動新的 process、`hosts.add`。
  - 舊的 host 照 `release_local_root`：還有別的 local root（例如彈出視窗）時，送 `DestroyLocalRoot`，記進 `retired_roots`；是最後一個時，整個 host `unload()`。
- **`opener`**：
  - Browser 沒有 HTML 的 opener 狀態。`BrowserView.openers` 只是分頁列的 UI：分頁放在哪裡、關掉時切到哪一個。noopener 的分頁和連結開的分頁也會記進去。
  - 沒有 `DidChangeOpener` 這類訊息。`window.opener = null` 不告訴 Browser。
  - renderer 那一邊是 `dom::Window` 的 `opener`，`dom_js` 的 `open_window` 設的。任一邊的 local root 離開共用的 renderer 時，`clear_openers_to` 把指向它的 `opener` 清掉，對方的 `closed` 是 true。
- **具名查找**：只在 renderer 裡，照 `Frames.pages[].related` 的 group。`CreateLocalRoot` 進來的 local root 一律是新的 group，就算是換回同一個 `BrowsingInstance` 的 host 也一樣。
- **`CreateNewWindow`**：
  - Browser 依序檢查：opener 不認得、sandbox 沒有 `allow-popups`、popup blocker。
  - process 的鎖不准時當成 noopener（跨網站的 iframe 開的）。
  - noopener 的是 `WebContents::new`，新的 `BrowsingInstance` 和 process，`window.open` 回 `null`；其他的是 `new_window_in`，共用 opener 的 `SiteInstance`。
  - 彈出視窗跨網站導覽時，在同一個 `BrowsingInstance` 裡換 renderer，兩邊的 `opener` 斷開，名字照留（RFC 0139 的已決定的事項第 3 條）。
- **`window.name`**：
  - Browser 記在 `FrameTreeNode.name`，換 renderer 時留著（`reset_with_local_token`），每次主 frame commit 都帶著（`CommitNavigation.frame_name`）。
  - renderer 只在 local root 的第一份文件用它。
  - 沒有任何地方會清掉它。
- **回應的 header**：
  - redirect 的 `RedirectInfo` 帶著完整的 `ResponseHead`。Browser 收到時（`on_navigation_redirected`）立刻 `follow_redirect`，只留網址和 timing。
  - 最後的回應在 `commit_response` 讀，現在只讀 `Content-Language`、`Content-Encoding`；`CommittedDocument` 不帶 header。
  - 沒有 response head 的 commit：錯誤頁、Browser 自己的 `about:` 頁面。
- **session history**：entry 只記 `site_info`，不記 `SiteInstance` 和 `BrowsingInstance`。上一頁、下一頁重新從網路載入（沒有 back/forward cache），在分頁現在的 `BrowsingInstance` 裡重新選 renderer。
- **兩種跑法**：`--process-per-tab`（預設）和 `--single-process` 只差在 renderer 的啟動方式（`RendererLauncher::Process`、`InProcess`），Browser 這一側的路一樣（RFC 0124 的已決定的事項第 11 條）。

## 選項

### 1. COOP 的回報

machopo 沒有 Reporting API：沒有 `Reporting-Endpoints`、`ReportingObserver`，也沒有送回報的地方。

**A. 這份不做**

- `Cross-Origin-Opener-Policy-Report-Only` 不讀，`report-to` 參數不看。
- WPT 的 `reporting/`（50 份）不納管，`docs/limitations.md` 記著。
- 優點：範圍小；回報不影響頁面看到的行為（沒有 report-only 時的 virtual browsing context group 也不用做）。
- 代價：用回報觀察 COOP 的網站（先送 report-only 試）在 machopo 上收不到。

**B. 這份一起做**

- 先做 Reporting API 的一部分（`Reporting-Endpoints`、排程送出、`ReportingObserver`），再做 COOP 的三種回報（navigation、access、report-only 的 virtual browsing context group）。
- 代價：Reporting API 本身就是一份 RFC 的大小；access report 要在 renderer 裡監看跨 group 的存取。

**決定：A**（2026-11-30，`README.md` 的已決定的事項第 1 條）。回報不改變頁面能做的事；`reporting/` 有 24 份同時送 COEP、14 份要跨源或跨網站的 window，現在做只多過 15 到 20 份。Reporting API 在 `X` 之後和 COEP 的回報一起另外開一份。

### 2. COOP 以外要不要換 `BrowsingInstance`

HTML 允許兩種「optionally」的換：使用者從瀏覽器的 UI 發起的跨網站導覽，和 group 裡只有一個 browsing context 時。Chrome 兩種都做：

- `kSecuritySwap`：網址列、書籤、搜尋（transition 是 `TYPED`、`AUTO_BOOKMARK`、`GENERATED`、`KEYWORD`）的跨網站導覽，不管 group 裡有沒有別的視窗。
- `kProactiveSwap`：為了 back/forward cache，group 裡沒有別的視窗時，大部分的導覽都換。

**A. 只做 COOP 的換**

- 優點：範圍只有 COOP。
- 代價：網址列輸入別的網站之後，分頁還在原本的 group 裡：它開過的、同網站的彈出視窗，之後還能用名字找到它；RFC 0140 記的那個差別（先前沒有 header 的同 origin 文件讓之後的 `?0` 沒有效果）也留著。

**B. 加上 Browser 發起的跨網站導覽（Chrome 的 `kSecuritySwap`）**

- machopo 的 Browser 發起的導覽：網址列，和 `--automation` 的導覽（WebDriver 的 Navigate To、CDP 的 `Page.navigate`）。Chromium 的 `PageHandler::Navigate` 沒給 transition 時是 `Typed`（`maybe_transition_type.value_or(Page::TransitionTypeEnum::Typed)`，`content/browser/devtools/protocol/page_handler.cc`），所以 CDP 的導覽和網址列一樣會換。上一頁下一頁、重新整理不算（Chromium 也不算，它們的 transition 不在那四種裡）。
- 和 COOP 的換走同一條路，只是觸發的條件不同。名字不清（Chromium 的 `kSecuritySwap` 的 `ShouldClearWindowName()` 是 false）。
- 優點：和 Chrome 一致；RFC 0140 的那個差別消失。
- 代價：網址列的跨網站導覽之後，分頁不再和它開過的彈出視窗同一個 group。之後再走回原本的網站時，不再和那些彈出視窗共用 renderer（A 的時候會共用，因為 `instance_for` 照 `BrowsingInstance` 找）。`opener` 在跨網站換 renderer 時本來就斷開了，這點不變。

**C. 再加上 `kProactiveSwap`**

- 它是為了 back/forward cache。machopo 沒有 back/forward cache，換了沒有好處。

**決定：B**（2026-11-30，`README.md` 的已決定的事項第 2 條）。觸發條件之外的都是 COOP 要的那條路，代價小；和 Chrome 不一致的地方少一個。

### 3. 同網站的一般分頁要不要共用 process

RFC 0124 的已決定的事項第 10 條（S0）：每個分頁自己的 renderer。那時 renderer 只能裝一個分頁；`W1` 之後一個 renderer 能裝好幾個（彈出視窗和 opener 共用）。

**A. 維持不共用**

- 和 Chromium 的預設一樣（`ProcessReusePolicy::kDefault`，超過 process 數的軟性上限才重用）。
- 優點：一個分頁當掉、卡住不影響另一個；不用動。

**B. 同網站的分頁共用**

- 優點：省記憶體。
- 代價：一個分頁卡在 script 裡時，同 process 的一起卡住；和 Chrome 不同。

**C. process 數的上限，超過時重用同網站的（Chrome 的 `IsProcessLimitReached`）**

- 代價：要量記憶體、定上限；和 COOP 無關。

**決定：A**（2026-11-30，`README.md` 的已決定的事項第 3 條）。C 需要時另外開一份。

### 4. `--single-process` 時怎麼換

RFC 0124 的已決定的事項第 11 條（I1）：renderer 是 Browser 的 process 裡的 thread 時，跨網站的導覽也換一組新的 thread（新的 V8 isolate），Browser 這一側只有一條路。

**A. 維持**：換 `BrowsingInstance` 也是換 renderer，`--single-process` 時就是一組新的 thread。

**B. 同一組 thread 裡換 frame**（Chromium 在 renderer 那一側的做法）

- 代價：renderer 要能同時裝好幾個 `BrowsingInstance` 的分頁，Browser 這一側要分兩條路；換不到安全上的好處（`--single-process` 本來就沒有隔離）。

**決定：A**（2026-11-30，`README.md` 的已決定的事項第 4 條）。

## WPT

`../third_party/wpt/html/cross-origin-opener-policy/` 約 114 份：

| 位置 | 份數 | 說明 |
| --- | --- | --- |
| 最上層 | 53 | 50 份是 `.https`；多數用 `dispatcher.js`（machopo 能跑） |
| `reporting/` | 50 | 要 Reporting API |
| `historical/` | 10 | |
| `tentative/noopener/` | 1 | |

最上層裡要 machopo 沒有的東西的：

- COEP：10 份（`coep-*`、`coop-coep-sandbox`、`navigate-to-aboutblank`、`popup-coop-by-sw`、`popup-redirect-same-origin-allow-popups`）。其中 4 份還要 `crossOriginIsolated`。
- `BroadcastChannel`：7 份。
- service worker：1 份（`popup-coop-by-sw`）。
- CSP 的 `sandbox`：`coop-csp-sandbox*`、`coop-navigate-same-origin-csp-sandbox`。
- 跨網站的彈出視窗留著 `opener`：`popup-*-with-cross-origin` 的 8 種有 6 種期望「preserved」，要 `S1`；同網站、同 origin 的變形在同一個 renderer 裡就能通過。

已經納管、可能會變的：`html/browsers/the-window-object/closed-attribute.window.js`（TIMEOUT，跨網站的彈出視窗）。
