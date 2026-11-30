# RFC 0145 的進度：Cross-origin isolation（COEP、`crossOriginIsolated`、`SharedArrayBuffer`）

<!-- 排程（開始實作）時複製進 RFC 的資料夾。怎麼更新見 docs/README.md 的「完成一步時」和「一份 RFC 做完時」。設計理由寫在 README.md，目前仍然成立的限制寫在 docs/limitations.md。 -->

開始日期：2026-11-30。

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 1. `net` 和 Browser：policy container、COEP 的解析和繼承、子資源和 iframe 的檢查、`credentialless` 拿掉 credentials、dedicated worker 的檢查 | 做完 | 2026-11-30 |
| 2. 隔離：COOP 的 `same-origin-plus-COEP`、`SiteInfo` 和 `BrowsingInstance` 的隔離維度、process 的鎖、`crossOriginIsolated`、`TimeClamper`、主 thread 的 `Atomics.wait` | 還沒開始 | |
| 3a. rusty_v8 的 fork 綁 per-context 的 callback 和 `InstallConditionalFeatures`、發 release；`bindings` 照 capability 裝 `SharedArrayBuffer` | 還沒開始 | |
| 3b. `SharedArrayBuffer` 在 agent cluster 裡共用 | 還沒開始 | |
| 3c. WPT 的匯入和預期；文件 | 還沒開始 | |

## 驗收

| 項目 | 怎麼驗證 |
| --- | --- |
| COEP 的解析：`require-corp`、`credentialless`，其他和壞的是 `unsafe-none`，參數不看，`-Report-Only` 不讀；只有 secure context（看最上層文件的 URL）有 | `cargo test -p net --lib cross_origin_embedder` |
| CORP 照 client 的 COEP：`require-corp` 把沒有 CORP 的當成 `same-origin`（自己的原因），`credentialless` 只對帶 credentials 的請求這樣 | `cargo test -p net --lib corp` |
| `credentialless` 的 `no-cors` 請求到別的 origin（或 redirect 經過別的 origin）不送也不存 cookie；CORS 的請求照舊 | `cargo test -p net --test it embedder_policy` |
| 每份文件的 policy container：回應的 COEP；`about:srcdoc` 照 parent、`about:blank` 和 `data:` 照 initiator、blob URL 照做出它的文件、iframe 的初始 `about:blank` 照 parent、彈出視窗的初始文件照 opener、`javascript:` 照它取代的；子 frame 沒有 COOP；上一頁回到 local scheme 的文件照 history 記著的 | `cargo test -p browser --test it cross_origin_embedder_policy` |
| loader 的請求照它的文件的 COEP：`require-corp` 的頁面和它的 `srcdoc` iframe 抓不到沒有 CORP 的跨源資源；不安全的最上層文件底下沒有 COEP | `cargo test -p browser --lib render_process_host`、`cargo test -p browser --test it cross_origin_embedder_policy` |
| iframe：parent 有 COEP 時，跨源的回應要有允許它的 CORP（redirect 的每一步都檢查，`credentialless` 的 parent 也要求），子文件自己的 COEP 要相容（blob URL 照做出它的文件的）；擋下的 commit 錯誤頁（`ERR_BLOCKED_BY_RESPONSE`）；parent 沒有 COEP 時都不檢查 | `cargo test -p net --lib corp`、`cargo test -p browser --test it cross_origin_embedder_policy` |
| dedicated worker：自己的 COEP 照腳本的回應（`blob:`、`data:` 照 owner 的，不安全的 context 沒有），owner 有、它沒有時腳本載入失敗（`error` 事件）；它的請求和它做的 blob URL 照它自己的 COEP | `cargo test -p browser --lib render_process_host`、`cargo test -p browser --test it cross_origin_embedder_policy` |

## 做過的檢查

每一步一段：日期和平台；新的測試；mutation test（弄壞了什麼、哪個測試失敗、沒抓到的和原因）；視窗裡的手動確認；找到的 bug；不穩定的測試；跑過的檢查和測試數字。

### 第 1 步（2026-11-30，Linux，Fedora 45，x86_64）

- 1a（`net`）：
  - `protocol::network::CrossOriginEmbedderPolicy`；`TrustedParams::embedder_policy`（Chromium 的 `ClientSecurityState`）；`BlockedByResponseReason` 加上 `CoepFrameResourceNeedsCoepHeader`、`CorpNotSameOriginAfterDefaultedToSameOriginByCoep`（錯誤的後綴和 DevTools 的名字照 Blink 的 `resource_error.cc` 和 `Network.pdl`）。
  - `net::cross_origin_embedder_policy`（`parse`、`of_response`）；`corp::blocks` 照 client 的 COEP 和這一步有沒有帶 credentials；`url_loader` 照 Fetch 的「cross-origin embedder policy allows credentials」（含 redirect-tainted origin）拿掉 credentials。
  - 新的測試：`net` 的 `cross_origin_embedder_policy` 的單元測試、`corp` 的三個、整合測試 `embedder_policy`（四個：`credentialless` 不送不存 cookie、redirect 經過別的 origin、CORS 照舊、`require-corp` 擋沒有 CORP 的）。
  - mutation test（`mutants-1a.toml`）：12 條全部抓到。
- 1b（policy container）：
  - `net::policy_container::PolicyContainer`（COOP、COEP，1d 加上 `is_web_secure_context`）取代 `FrameTreeNode`、`Committing`、`CommittedDocument`、`LoaderParams`、彈出視窗的建立參數、blob URL 的登記各自的 `opener_policy`；`NavigationRequest` 記著 initiator 的 container（history 優先）；`FrameNavigationEntry` 記著 local scheme 文件的；子 frame 的文件一律沒有 COOP。
  - 新的測試：`browser` 的整合測試 `cross_origin_embedder_policy`（繼承的七種文件、上一頁、彈出視窗、`no-cors` 的載入、不安全的 context）、`render_process_host` 的 `check_request` 帶 COEP。
  - mutation test（`mutants-1b.toml`）：14 條全部抓到。第一次有一條沒抓到（「`about:blank` 不繼承」：測試裡的 `about:blank#navigated` 是初始 `about:blank` 的 fragment 導覽，沒有換文件），改成 iframe 先載入一份文件、再由 parent 導覽到 `about:blank`；1c 之後又有一條沒抓到（「`data:` 的文件用回應的 container」：同一個函式裡「local scheme 照 initiator」算了兩次，第二次多餘），改成只算一次。
- 1c（iframe）：
  - `net::blocks_navigation`（Chromium 的 `IsNavigationBlocked`）；`WebContents::embedder_policy_refuses`，在回應（`X-Frame-Options` 之前，照 Chromium）、redirect 的每一步和 blob URL 的 commit 檢查，擋下的 commit 錯誤頁。
  - 新的測試：`net` 的 `corp` 的一個、`browser` 的 `a_pages_embedder_policy_refuses_its_child_frames`、`a_blob_of_a_maker_without_an_embedder_policy_is_refused`（兩個分頁共用 partition：另一個分頁沒有 COEP 的文件做出的 blob URL；同一個頁面裡做不出這種 maker）。
  - mutation test（`mutants-1c.toml`）：9 條全部抓到。
  - WPT 的 `html/cross-origin-embedder-policy/` 裡和第 1 步有關的 16 個（`--all` 跑，還沒加進清單）：擋與不擋的行為和預期一致；失敗的都卡在 machopo 缺的東西（`window.origin`、`innerText`、`BroadcastChannel`、`ReportingObserver`、iframe 的 `javascript:` `src` 不執行）。`window.origin` 和 `crossOriginIsolated` 同一個 mixin，第 2 步一起做。
- 1d（dedicated worker）：
  - `Worker` 記著自己的 COEP（`OnceLock`：network thread 在腳本的回應來時設、IO thread 之後只讀）；`WorkerScriptCheck`（Chromium 的 `DedicatedWorkerHost::CheckCOEP`）；`check_request`、`check_blob_url` 用 worker 的；`PolicyContainer::is_web_secure_context`（每份文件 commit 時照最上層的 URL 算，worker 照 owner 的）。
  - 寫測試時找到：commit 時 loader 的 container 只換了 COEP 和 COOP，`is_web_secure_context` 還是前一份文件的，worker 的 header 因此不算數；改成整個用新文件的（子 frame 的 COOP 照舊）。
  - 新的測試：`render_process_host` 的 `a_workers_script_is_checked_by_its_owners_embedder_policy`、`a_blob_urls_policy_container_is_its_makers`、worker 的請求帶自己的 COEP；`browser` 的 `a_worker_has_its_own_embedder_policy`（四種）。
  - mutation test（`mutants-1d.toml`）：9 條抓到 8 條。沒抓到的「blob URL 的 worker 腳本不檢查」是等價的（blob 腳本的 worker 一律用 owner 的 COEP、不被擋，沒記下時也退回 owner 的），記在 `docs/test-gaps.md` 的「等價、不用處理的 mutation」。
- 改到 COOP 的地方（搬進 container）、CORP、worker 和 base URL 的 WPT（`html/cross-origin-opener-policy`、`fetch/cross-origin-resource-policy`、`workers`、`html/infrastructure/urls/base-url`）：沒有非預期的結果。
- 段落的檢查：`cargo test --workspace` 5436 個全過；`cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`sanity.py` 的七項都過（clippy 抓到測試裡一個太複雜的型別，改成型別別名）。
- 不穩定的測試：`browser` 的 `window_open::new_window_in_shares_host_sets_initial_loader_and_carries_name_across_swap` 在整個 `it` 跑一次時等事件逾時，單獨跑三次、之後整個 binary 跑都過；和這一步無關（它的流程沒有 COEP），先記下。
