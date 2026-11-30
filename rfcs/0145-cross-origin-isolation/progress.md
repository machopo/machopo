# RFC 0145 的進度：Cross-origin isolation（COEP、`crossOriginIsolated`、`SharedArrayBuffer`）

<!-- 排程（開始實作）時複製進 RFC 的資料夾。怎麼更新見 docs/README.md 的「完成一步時」和「一份 RFC 做完時」。設計理由寫在 README.md，目前仍然成立的限制寫在 docs/limitations.md。 -->

開始日期：2026-11-30。

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 1. `net` 和 Browser：policy container、COEP 的解析和繼承、子資源和 iframe 的檢查、`credentialless` 拿掉 credentials、dedicated worker 的檢查 | 做完 | 2026-11-30 |
| 2. 隔離：COOP 的 `same-origin-plus-COEP`、`SiteInfo` 和 `BrowsingInstance` 的隔離維度、process 的鎖、`crossOriginIsolated` 和 `origin`、`TimeClamper`、主 thread 的 `Atomics.wait` | 做完了 | |
| 3a. rusty_v8 的 fork 綁 per-context 的 callback 和 `InstallConditionalFeatures`、發 release；`bindings` 照 capability 裝 `SharedArrayBuffer` | 做完了（macOS 的 prebuilt 在重跑） | |
| 3b. `SharedArrayBuffer` 在 agent cluster 裡共用 | 做完了 | |
| 3c. WPT 的匯入和預期；文件 | 還沒開始 | |

## 驗收

| 項目 | 怎麼驗證 |
| --- | --- |
| COEP 的解析：`require-corp`、`credentialless`，其他和壞的是 `unsafe-none`，參數不看，`-Report-Only` 不讀；只有 secure context（看最上層文件的 URL）有 | `cargo test -p net --lib cross_origin_embedder` |
| CORP 照 client 的 COEP：`require-corp` 把沒有 CORP 的當成 `same-origin`（自己的原因），`credentialless` 只對帶 credentials 的請求這樣 | `cargo test -p net --lib corp` |
| `credentialless` 的 `no-cors` 請求到別的 origin（或 redirect 經過別的 origin）不送也不存 cookie；CORS 的請求照舊 | `cargo test -p net --test it embedder_policy` |
| 每份文件的 policy container：回應的 COEP；`about:srcdoc` 照 parent、`about:blank` 和 `data:` 照 initiator、blob URL 照做出它的文件、iframe 的初始 `about:blank` 照 parent、彈出視窗的初始文件照 opener、`javascript:` 照它取代的；子 frame 的 COOP 是最上層文件的（同源時，不同源的沒有）；上一頁回到 local scheme 的文件照 history 記著的 | `cargo test -p browser --test it cross_origin_embedder_policy` |
| loader 的請求照它的文件的 COEP：`require-corp` 的頁面和它的 `srcdoc` iframe 抓不到沒有 CORP 的跨源資源；不安全的最上層文件底下沒有 COEP | `cargo test -p browser --lib render_process_host`、`cargo test -p browser --test it cross_origin_embedder_policy` |
| iframe：parent 有 COEP 時，跨源的回應要有允許它的 CORP（redirect 的每一步都檢查，`credentialless` 的 parent 也要求），子文件自己的 COEP 要相容（blob URL 照做出它的文件的）；擋下的 commit 錯誤頁（`ERR_BLOCKED_BY_RESPONSE`）；parent 沒有 COEP 時都不檢查 | `cargo test -p net --lib corp`、`cargo test -p browser --test it cross_origin_embedder_policy` |
| COOP `same-origin` 加上相容的 COEP 是 `same-origin-plus-COEP`（不安全的 context 沒有）；它在 COOP 的表裡和 `same-origin` 同一類（值和 origin 都相同才不換），它的頁面裡跨源的 frame 開的視窗沒有 opener | `cargo test -p net --lib cross_origin_opener`、`cargo test -p browser --lib cross_origin_opener` |
| 隔離放進 process 模型：`SiteInfo` 帶隔離狀態，isolated 和不是的、不同 isolated group 的不相符；renderer 登記 loader 時隔離狀態不同就拒絕（兩種 process 鎖的模式）；isolated 頁面的子 frame 和彈出視窗的初始文件在它的 group 裡 | `cargo test -p browser --lib -- site_info render_process_host`、`cargo test -p browser --test it cross_origin_isolation` |
| capability：isolated 的頁面、它的 `srcdoc` 和初始 `about:blank` 子 frame、它的 dedicated worker 有，跨源的子 frame、`data:` 的 worker、一般的頁面沒有；`self.origin`；`performance.now()` 細到 5 µs；主 thread 的 `Atomics.wait` 丟 `TypeError`；DevTools 的 `crossOriginIsolatedContextType` | `cargo test -p browser --test it cross_origin_isolation`、`cargo test -p shell --test it devtools::a_frame_tells_whether_it_is_cross_origin_isolated` |
| `SharedArrayBuffer` 的建構子只在有 capability 的 realm（不可列舉），沒有的沒有（共享的 `WebAssembly.Memory` 的 buffer 照舊是）：最上層和導覽之後的 window、iframe 和彈出視窗的初始 `about:blank`、remote frame 換回 local 的初始 `about:blank`、沿用初始 `about:blank` 的 window 的文件（capability 變了也跟著裝）、dedicated worker；isolated 頁面裡的每個 realm 的 `SharedArrayBuffer` 和它的 `crossOriginIsolated` 一致 | `cargo test -p dom_js --test it -- conditional_features window_open::a_new_windows_initial_about_blank_has_its_openers remote_frame::a_child_made_local_again`、`cargo test -p browser --test it cross_origin_isolation` |
| `SharedArrayBuffer` 在 agent cluster 裡共用同一塊記憶體：isolated 頁面和它的 dedicated worker（`data:` 的也是：在 owner 的 agent cluster）、同源的子 frame、自己的 `MessageChannel`；跨源的子 frame 收到 `messageerror`；`structuredClone` 給同一塊記憶體的新 `SharedArrayBuffer`，一則訊息裡的每個各是自己的；存起來的（`history.pushState`）和沒有 capability 的 realm 送的（`structuredClone`、`postMessage`、`MessagePort`）丟 `DataCloneError`（Chrome 的訊息） | `cargo test -p browser --test it cross_origin_isolation`、`cargo test -p dom_js --test it shared_memory` |
| `TimeClamper`：精度的倍數（下面那個或下一個）、同一個時間結果一樣、不倒退、門檻有 jitter、負的時間照絕對值；「現在」和 time origin 各自 clamp 再相減（整數微秒） | `cargo test -p dom_api --lib time_clamper` |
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

### 第 2 步（2026-12-01，Linux，Fedora 45，x86_64）

- 2a（COOP）：`net::cross_origin_opener_policy::of_response` 用同一個回應的 COEP 補成 `SameOriginPlusCoep`（Chromium 的 `AugmentCoopWithCoep`，redirect 的每一步也是）；`requires_swap` 和 `suppresses_opener` 照 Chromium 把它當成 `same-origin` 的一類。
- 2b（process 模型）：`SiteInfo::Web::isolation`（`isolated`、`isolation`）；`LoaderParams::isolation`，`register_loader` 比對；`FrameTree::isolation`（main frame 的文件是 `same-origin-plus-COEP` 時是它的 origin）；`WebContents::isolation_of`，main frame 和子 frame 的 site、commit 時的 loader 都用它（history 記著的 site 也照這次的回應重算）。
- 2c（renderer）：
  - `CommitNavigation::cross_origin_isolated`（Browser 照 isolation 和祖先的 origin 算）；`dom::ExecutionContext` 記著 capability；`dom_api::set_document_cross_origin_isolated`、`inherit_cross_origin_isolated`（`dom_js` 建初始 `about:blank` 的三處）；`WorkerStart::owner_cross_origin_isolated`、`WorkerGlobalParams::cross_origin_isolated`。
  - `self.origin`、`self.crossOriginIsolated`（window、worker）；DevTools 的 `crossOriginIsolatedContextType`。
  - `dom_api::time_clamper`（Blink 的 `TimeClamper`），取代原本的 `coarsen`；`performance.now()`、`timeOrigin`、Navigation Timing、rAF、IntersectionObserver、idle 的 deadline 照各自的 execution context，「現在」和 time origin 各自 clamp。`Event.timeStamp`：一開始在 `Event` 記 time origin 和 capability，`dom` 的 `an_event_fits_its_slot` 抓到 `Event` 從 48 bytes 變成 56 bytes；Blink 用讀它的 `ScriptState` 換算，但 machopo 的 attribute getter 拿不到目前的 realm（`#[front]` 只給 setter），改成只在 `Event` 的 `flags` 空著的一個 bit 記 capability，clamp 相對的時間（記在 `docs/limitations.md`）。
  - window 的 isolate `set_allow_atomics_wait(false)`。
  - idle：第一版把 deadline 用 `coarsen_in` clamp，jitter 進位時 deadline 比實際晚，timeout 跑的 callback 的 `timeRemaining()` 是 0.1 不是 0（`browser` 的 `navigation::links::idle_callbacks` 在整個 crate 跑時抓到一次，單獨跑 5 次都過：要看 clamp 落在哪一格）。改成照 Blink 存原始的 deadline，`timeRemaining()` 用 `time_clamper::floor_remaining` 照 realm 的精度往下取整（不加 jitter：保留原本「不超過剩下的時間」）。
  - 照 jitter 改的測試：`dom_api` 的 `animation_frame::callbacks_run_in_order_once`、`intersection` 的三個（`whole_if_near`）、`dom_js` 的 `intersection_observers::the_task_calls_the_observers_back`、`performance::the_navigation_entry_and_the_legacy_timing`：寫死的往下取整的值改成容許差一格。
  - jitter 讓一部分寫死時間的測試只在某些 secret 下失敗（每次執行的 secret 不同，單獨重跑常常過）。找到的：
    - `shell` 的 `navigation_timing::the_entry_of_a_redirected_load`：比 `|navigationStart − timeOrigin| < 1`，但 `navigationStart` 是原始的 time origin 取整毫秒（照 Chrome，不 clamp），`timeOrigin` clamp 時可能進位到下一個整毫秒，剛好差 1（原始時間落在一毫秒的最後 100 µs 又進位，約 5%）。第一次在整個 `shell` 跑時失敗、單獨跑 30 次都過，原本以為是負載。改成 `<= 1`；`dom_js` 的 `performance::the_navigation_entry_and_the_legacy_timing` 的 `navigationStart === Math.floor(timeOrigin)` 同理改成差 0 到 1。
    - `dom_api` 的 `animation_frame::what_callbacks_request_and_cancel`（1.0 變 0.9：改成 `whole_if_near`）；`animation_frame::callbacks_run_in_order_once` 和 `intersection::an_entrys_time_is_its_computations` 的範圍少算了 time origin 那一格：「現在」和 time origin 各自 clamp、各自可能進位，結果是兩者地板的差（比原本的時間少不到一格）再加減一格，16.789 是 16.6 到 16.9。`time_clamper` 的單元測試的界線同理改成小於兩格。
    - 修完後和時間有關的測試各重跑多次（`dom_api` 的整合測試和單元測試 40 次；`dom_js` 的 performance、intersection、idle、animation、event、timer 20 次；`shell` 的 navigation_timing、performance、idle、event_timing、animation 和 `browser` 的 idle、`cross_origin_isolation` 10 次），都過。
    - 寫進 `docs/testing.md` 的「寫測試時避開不穩定」。
- WPT（`hr-time`、`navigation-timing`、`performance-timeline`、`user-timing`、`intersection-observer`、`requestidlecallback`、`html/webappapis/animation-frames`、`dom/events`、`html/cross-origin-opener-policy`、`html/webappapis/structured-clone`、`html/infrastructure/safe-passing-of-structured-data`、`workers`、`fetch/cross-origin-resource-policy`）：
  - 意外的通過：COOP 的 `coep-*` 和 `no-https` 的 `Bonus: window.crossOriginIsolated`、`coep-with-same-origin` 的 `Same-origin popup without coep`、`coep-navigate-popup` 的 `?2-3`；`hr-time` 的 `clamped-time-origin`、`timing-attack`；六個 `Growable SharedArrayBuffer`（複製 SAB 丟 `DataCloneError` 時測試要 `self.crossOriginIsolated` 是 `false`，原本是 `undefined`）。全部照新的結果更新預期。
  - 退步一個：`navigate-to-aboutblank` 的 `same-origin-plus-COEP` 的情況：isolated 頁面裡同源的 iframe 把同源的 popup 導覽到 `about:blank`，popup 換了 `BrowsingInstance`（`closed`）。原因：`about:blank` 繼承 iframe 的 policy container，而子 frame 的文件一律沒有 COOP，那份 `about:blank` 不是 `same-origin-plus-COEP`、隔離狀態和 popup 的鎖不同，換了 renderer。照 Chromium 改成子 frame 的文件（`frame_tree` 的初始 `about:blank`、`javascript:` URL 的文件也是）帶最上層文件的 COOP（和它同源時），loader 直接拿文件的 container；`browser` 的 `cross_origin_embedder_policy::documents_have_their_embedder_policy_and_inherit_it` 原本斷言子 frame 都沒有 COOP，改成同源的有、`data:` 的沒有。
- 階段檢查（最後一次）：`cargo test --workspace --no-fail-fast` 5447 個都過，`cargo fmt --check`、clippy（`-D warnings`）、`sanity.py` 的七項都過。過程中：`cargo fmt --check` 過；clippy 抓到 `time_clamper` 測試裡的數字分組、`set_site_info` 的 `Err`（`SiteInfo` 多了隔離的 origin，超過 128 bytes：改成 `Box<SiteInfo>`，`Option` 本來就一定是 `Some`）；`sanity.py boundary` 抓到 `time_clamper` 的 `static SECRET`（每個 process 一個，照 Blink：加進 `STATICS_ALLOWED`，理由是它只決定每一格的門檻，對哪個頁面都一樣）；`cargo test --workspace` 504 個 binary 中一個失敗：`browser` 的 `cookies::a_profiles_http_cache_outlasts_its_storage`，單獨跑 3 次都過，和這一段無關（沒動到 cookie 和 HTTP cache），記下來。
- mutation test（`mutants-2.toml`）：22 條，第一次有一條沒抓到（「子 frame 的文件 commit 時沒設 capability」：測試裡同源的子 frame 都沿用初始 `about:blank` 的 window，它已經從 parent 繼承了），補了一個先載入跨源頁面、再導覽回同源的子 frame（`same`：新的 window，capability 只能從 commit 來）之後抓到。
  之後加了四條（子 frame 的文件、初始 `about:blank`、`javascript:` URL 的文件沒有最上層的 COOP；isolated 的 realm 的 `timeRemaining()` 和不是的一樣粗：整合測試的頁面加了 `idle`，2000 次 `timeRemaining()` 裡有不在 100 µs 格子上的），連同第一次漏掉的那條共 5 條，全部抓到。`mutants-1b.toml` 有四條的 `from` 因為這一段的改動對不上了（loader 拿文件的 container、初始 `about:blank` 和 `javascript:` 的 container、子 frame 的 COOP），照新的程式改寫後重跑。
- 新的測試：`net` 的 `same_origin_with_coep_is_same_origin_plus_coep`；`browser` 的 `site_info::tests::isolation_is_part_of_the_site`、`render_process_host::tests::a_renderer_takes_loaders_of_its_isolation_alone`、COOP 的表（五個值）、整合測試 `cross_origin_isolation`（兩個）；`dom_api` 的 `time_clamper` 的五個；`shell` 的 `devtools::a_frame_tells_whether_it_is_cross_origin_isolated`。

### 第 3a 步（2026-12-01，Linux，Fedora 45，x86_64）

- fork（`c01e88b`，`machopo: SharedArrayBuffer per context`）：`Isolate::set_shared_array_buffer_constructor_enabled_callback`（`SharedArrayBufferConstructorEnabledCallback`）和 `Isolate::install_conditional_features`，`binding.cc` 兩個 glue，`README.machopo.md` 記一筆；fork 自己沒有測試（之前的 glue 也是），由 machopo 的測試涵蓋。本機 `ci.py v8 --profile release`（增量，9 秒：只重編 `binding.cc`），`nm` 確認兩個 symbol 在裡面，machopo 用 `RUSTY_V8_ARCHIVE` 連結它開發和測試。照已決定的事項第 11 條，測過就 push `machopo` 和 tag `machopo-v152.2.0-32`（fork 的 remote 是 HTTPS，這台機器上沒有它的憑證，用 SSH 的網址 push，沒改 remote），`machopo-release` 的 workflow 開始編。`RUSTY_V8_MIRROR_TAG` 移到 `-32`：`ci.py third-party` 比對 fork 的 checkout 和釘的 tag，不移的話 `test.py mutate` 停在檢查。fork 裡 build 產生的 `gen/src_binding_ptrcomp_release_x86_64-unknown-linux-gnu.sum` 開始前就被 build 改過（網址換成 `-31`），本機編 V8 時被刪掉，`git restore` 回去（之後的 build 照 tag 重寫）。
- machopo：
  - `bindings`：`--enable-sharedarraybuffer-per-context` 放在 platform 的 `PINNED_FLAGS`（任何 job 換的 flag 都蓋不掉）；`set_shared_array_buffer_check` 和 trampoline `shared_array_buffer_enabled`（`unsafe`：從 context 開 callback scope，寫進 `soundness.md`）。
  - `dom_js`：`conditional_features`（callback 經過 context 的 global 找 window 或 worker global，回答它的 capability；`install` 呼叫 `InstallConditionalFeatures`）。`create_window_realm` 多帶 capability，設好之後裝；worker 的 realm 建好之後裝；沿用初始 `about:blank` 的 window 的文件設 capability、再裝一次（V8 只加不減）；初始 `about:blank` 的三處（iframe、彈出視窗、remote frame 換回 local）建 realm 前讀 creator 的 capability 傳進去，`dom_api::inherit_cross_origin_isolated` 拿掉。
  - engine 的 `create_sandboxed_window` 多帶 `cross_origin_isolated`（已決定的事項第 10 條），renderer 的兩處改傳參數，拿掉事後的設定。
- 新的測試：`dom_js` 的 `conditional_features`（三個：有 capability 的 window 有不可列舉的建構子、沒有的沒有而共享的 `WebAssembly.Memory` 的 buffer 照舊是；iframe 的初始 `about:blank` 照 parent；沿用初始 window 的文件 capability 變了也裝）、`window_open::a_new_windows_initial_about_blank_has_its_openers_capability`、`remote_frame::a_child_made_local_again_has_its_parents_capability`；`browser` 的 `cross_origin_isolation` 每個 realm（自己、`srcdoc`、初始 `about:blank`、跨源和同源的子 frame、worker、`data:` 的 worker）回報時檢查 `SharedArrayBuffer` 和 `crossOriginIsolated` 一致（寫的時候兩個錯：輔助函式和既有的 `const told` 重名、`data:` worker 的 URL 用單引號包著含單引號的程式，都是整段腳本不跑、等到逾時）。
- `mutants-2.toml` 有三條因為這一段的改動對不上了（renderer 兩處 commit 時設 capability 改成建 window 的參數、iframe 的初始 `about:blank` 不再用 `inherit_cross_origin_isolated`），照新的位置改寫後重跑，三條都抓到。
- mutation test（`mutants-3a.toml`，連結本機的 V8）：13 條全部抓到（flag 沒釘、callback 沒設、callback 一律答是、trampoline 一律答否、window／worker 的 realm 沒裝、新 window 沒設 capability、沿用 window 沒設 capability 或沒裝、導覽的 window 一律沒有、三處初始 `about:blank` 沒有 creator 的）。
- 測試（連結本機的 V8）：`bindings` 82、`dom_api` 248、`dom_js` 600、`renderer` 136、`browser` 386 個都過；`shell` 923 個中 `renderer_sandbox::a_renderer_process_has_only_the_listed_part_of_its_browsers_environment` 失敗一次（renderer 的環境讀到空的：`MACHOPO_TEST_SWITCH` 是 `None`，但祕密和 `HOME` 也是 `None`），單獨跑 5 次都過；RFC 0143 的 progress 記過它在整個 `shell` 跑十次失敗一次，和這一段無關。WPT（`html/webappapis/structured-clone`、`html/infrastructure/safe-passing-of-structured-data`、`workers`、`webmessaging`、`html/canvas/element/pixel-manipulation`、`webidl`、`FileAPI`、`WebCryptoAPI`、`fetch/api`、`html/cross-origin-opener-policy`、`hr-time`）0 個非預期的結果。- release（`machopo-v152.2.0-32`）：Linux 的 release、debug 和 Windows 的 release 編好（約 1.5 小時）；macOS 的兩個 job 一直沒派到 runner（GitHub：「The job was not acquired by Runner … even after multiple attempts」，macOS arm64 的容量不足），15 分鐘後被取消，整個 run 結束後只重跑那兩個。
- 連結下載的 prebuilt V8（不設 `RUSTY_V8_ARCHIVE`，build script 的 `RUSTY_V8_MIRROR_TAG=machopo-v152.2.0-32`）：`cargo test --workspace --no-fail-fast` 5451 個通過、1 個失敗：`shell` 的 `browser_view::the_page_before_shows_till_another_sites_renderer_draws_if_the_user_acted_on_it`，單獨跑 5 次都過。原因是測試的寫法：`until_pixel` 讀像素時 `pixel()` 先 `draw()`，`draw()` 處理 Viz 的訊息，新的 sink 的第一個 frame 在這時到的話，Browser 的 `FirstFrame` 事件放進佇列，但 `until_pixel` 看到藍色就結束、沒把它交給 view，緊接著的斷言看到 `fallback_surface_id` 還在。改成 `until_pixel` 結束時把佇列裡的事件也交給 view（事件是同步放進佇列的，交一次就夠）；`browser_view` 的 55 個都過。和這一段無關，是 RFC 0124 的測試。

### 第 3b 步（2026-12-01，Linux，Fedora 45，x86_64）

- `dom`：`AgentCluster`（`agent_cluster.rs`：群組和 origin）；`Cx::set_page_group`、`remove_page_group`（頁面的群組，照 `session_history` 的方式照頁面存）、`context_agent_cluster`（window 的：它的文件的頁面的群組和 origin，即時算；dedicated worker 的：記著的）、`set_context_agent_cluster`；`ExecutionContext::agent_cluster`；`SerializedMessage::agent_cluster`（訊息共用的記憶體的 agent cluster，Blink 的 `IsLockedToAgentCluster`）。
- `dom_api`：`WorkerStart::owner_agent_cluster`、`WorkerGlobalParams::agent_cluster`；renderer 的 worker thread 把它交給 worker 的 realm。
- `dom_js`：`create_page` 和彈出視窗的 `create_opened_page` 之後告訴 dom 頁面的群組（`frames::tell_page_group`），`close_page` 拿掉；序列化的 delegate 的 `get_shared_array_buffer_id`（存起來的、沒有 capability 的 realm 丟 `DataCloneError`，訊息照 Blink 的 `V8ScriptValueSerializer`；否則記下 backing store，delegate 借用呼叫者的 `Cell`，不用 `Rc`）；訊息帶著它們和送出端的 agent cluster；反序列化先比 agent cluster（不同就失敗：`messageerror`），`get_shared_array_buffer_from_id` 用同一個 backing store 建新的 `SharedArrayBuffer`。
- 跨 process 的 `postMessage` 還沒做，所以不必處理「帶記憶體的訊息到別的 process」；User Timing 的 `detail` 存成 bytes，帶不了記憶體，照舊 `DataCloneError`（記在 `docs/limitations.md`，和 Chrome 不同）。
- 新的測試：`browser` 的 `cross_origin_isolation::an_isolated_pages_memory_is_shared_within_its_agent_cluster`（worker、`data:` 的 worker、同源的子 frame、`MessageChannel` 都寫到同一塊記憶體，跨源的子 frame 收到 `messageerror`；第一次寫就過）；`dom_js` 的 `shared_memory`（三個）。測試的 literal 照新的欄位改（`dom`、`dom_api`、`dom_js`、`renderer`）。
- mutation test（`mutants-3b.toml`）：10 條全部抓到（存起來的也共用、沒有 capability 也共用、訊息沒記 agent cluster、收件者不比、每個都當成第一個、backing store 沒交給 deserializer、window 的 agent cluster 不看 origin、worker 的 realm 沒記、`WorkerStart` 給錯、worker thread 弄丟）。群組那一半測不到（machopo 沒有跨群組送訊息的路），記在 `docs/test-gaps.md`。
- 檢查：clippy 抓到 `SerializedMessage` 多了 `AgentCluster`（裡面的 `url::Origin`）超過 128 bytes（`message_pipe` 的 `Result` 的 `Err`），和 `WorkerStart` 讓兩個測試的列舉超過 `large_enum_variant` 的界線：兩者的 agent cluster 都改成 `Box`（帶記憶體的訊息、建 worker 都少，只在那時配置）；對不上的三條 mutant 照新的寫法改寫重跑，都抓到。`dom` 264、`dom_api` 248、`dom_js` 603、`renderer` 136、`browser` 387、`shell` 924 個都過；`cargo fmt --check`、clippy、`sanity.py` 七項都過。WPT（`html/webappapis/structured-clone`、`html/infrastructure/safe-passing-of-structured-data`、`workers`、`webmessaging`、`html/cross-origin-opener-policy`、`hr-time`）3 個意外的通過：`workers/` 的 `Worker-creation-happens-in-parallel`、`Worker-postMessage-happens-in-parallel`、`postMessage_block`（帶 COOP、COEP 的 `.headers`，用 `SharedArrayBuffer` 看 worker 是不是平行在跑），預期照新的結果更新（三個 `.ini` 拿掉）。

