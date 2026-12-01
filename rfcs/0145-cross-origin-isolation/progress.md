# RFC 0145 的進度：Cross-origin isolation（COEP、`crossOriginIsolated`、`SharedArrayBuffer`）

<!-- 排程（開始實作）時複製進 RFC 的資料夾。怎麼更新見 docs/README.md 的「完成一步時」和「一份 RFC 做完時」。設計理由寫在 README.md，目前仍然成立的限制寫在 docs/limitations.md。 -->

開始日期：2026-11-30。完成：2026-12-01，Linux（Fedora 45，x86_64）。

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 1. `net` 和 Browser：policy container、COEP 的解析和繼承、子資源和 iframe 的檢查、`credentialless` 拿掉 credentials、dedicated worker 的檢查 | 做完 | 2026-11-30 |
| 2. 隔離：COOP 的 `same-origin-plus-COEP`、`SiteInfo` 和 `BrowsingInstance` 的隔離維度、process 的鎖、`crossOriginIsolated` 和 `origin`、`TimeClamper`、主 thread 的 `Atomics.wait` | 做完 | 2026-12-01 |
| 3a. rusty_v8 的 fork 綁 per-context 的 callback 和 `InstallConditionalFeatures`、發 release；只在有 capability 的 realm 裝 `SharedArrayBuffer` | 做完 | 2026-12-01 |
| 3b. `SharedArrayBuffer` 在 agent cluster 裡共用 | 做完 | 2026-12-01 |
| 3c. WPT 的匯入和預期（匯入時找到的：blob URL 的 worker 的 COEP、HTTP cache 照 credentials 分開）；文件 | 做完 | 2026-12-01 |

## 驗收

| 領域 | 項目 | 怎麼驗證 |
| --- | --- | --- |
| COEP | 解析：`require-corp`、`credentialless`，其他和壞的是 `unsafe-none`，參數不看，`-Report-Only` 不讀；只有 secure context（看最上層文件的 URL）有 | `cargo test -p net --lib cross_origin_embedder` |
| COEP | CORP 照 client 的 COEP：`require-corp` 把沒有 CORP 的當成 `same-origin`（自己的原因），`credentialless` 只對帶 credentials 的請求這樣 | `cargo test -p net --lib corp` |
| COEP | `credentialless` 的 `no-cors` 請求到別的 origin（或 redirect 經過別的 origin）不送也不存 cookie；CORS 的請求照舊；也拿不到帶 credentials 的請求存在 HTTP cache 的回應（cache 照 credentials 分開） | `cargo test -p net --test it embedder_policy`、`cargo test -p net --lib http_cache::key` |
| COEP | loader 的請求照它的文件的 COEP：`require-corp` 的頁面和它的 `srcdoc` iframe 抓不到沒有 CORP 的跨源資源；不安全的最上層文件底下沒有 COEP | `cargo test -p browser --lib render_process_host`、`cargo test -p browser --test it cross_origin_embedder_policy` |
| COEP | iframe：parent 有 COEP 時，跨源的回應要有允許它的 CORP（redirect 的每一步，`credentialless` 的 parent 也要求），子文件自己的 COEP 要相容（blob URL 照做出它的文件的）；擋下的 commit 錯誤頁（`ERR_BLOCKED_BY_RESPONSE`）；parent 沒有 COEP 時都不檢查 | `cargo test -p net --lib corp`、`cargo test -p browser --test it cross_origin_embedder_policy` |
| COEP | dedicated worker：自己的 COEP 照腳本的回應（`blob:` 照做出那個 URL 的，`data:` 照 owner 的，不安全的 context 沒有），owner 有、它沒有時腳本載入失敗（`error` 事件）；它的請求和它做的 blob URL 照它自己的 | `cargo test -p browser --lib render_process_host`、`cargo test -p browser --test it cross_origin_embedder_policy` |
| policy container | 每份文件的：回應的 COEP；`about:srcdoc` 照 parent、`about:blank` 和 `data:` 照 initiator、blob URL 照做出它的文件、iframe 的初始 `about:blank` 照 parent、彈出視窗的初始文件照 opener、`javascript:` 照它取代的；子 frame 的 COOP 是最上層文件的（同源時，不同源的沒有）；上一頁回到 local scheme 的文件照 history 記著的 | `cargo test -p browser --test it cross_origin_embedder_policy` |
| 隔離 | COOP `same-origin` 加上相容的 COEP 是 `same-origin-plus-COEP`（不安全的 context 沒有）；它在 COOP 的表裡和 `same-origin` 同一類，它的頁面裡跨源的 frame 開的視窗沒有 opener | `cargo test -p net --lib cross_origin_opener`、`cargo test -p browser --lib cross_origin_opener` |
| 隔離 | process 模型：`SiteInfo` 帶隔離狀態，isolated 和不是的、不同 isolated group 的不相符；renderer 登記 loader 時隔離狀態不同就拒絕（兩種 process 鎖的模式）；isolated 頁面的子 frame 和彈出視窗的初始文件在它的 group 裡 | `cargo test -p browser --lib -- site_info render_process_host`、`cargo test -p browser --test it cross_origin_isolation` |
| capability | isolated 的頁面、它的 `srcdoc` 和初始 `about:blank` 子 frame、同源的子 frame、它的 dedicated worker 有，跨源的子 frame、`data:` 的 worker、一般的頁面沒有；`self.origin`；`performance.now()` 和 `timeRemaining()` 細到 5 µs；主 thread 的 `Atomics.wait` 丟 `TypeError`；DevTools 的 `crossOriginIsolatedContextType` | `cargo test -p browser --test it cross_origin_isolation`、`cargo test -p shell --test it devtools::a_frame_tells_whether_it_is_cross_origin_isolated` |
| `SharedArrayBuffer` | 建構子只在有 capability 的 realm（不可列舉），沒有的沒有（共享的 `WebAssembly.Memory` 的 buffer 照舊是）：最上層和導覽之後的 window、iframe 和彈出視窗的初始 `about:blank`、remote frame 換回 local 的初始 `about:blank`、沿用初始 `about:blank` 的 window 的文件（capability 變了也跟著裝）、dedicated worker；isolated 頁面裡的每個 realm 的 `SharedArrayBuffer` 和它的 `crossOriginIsolated` 一致 | `cargo test -p dom_js --test it -- conditional_features window_open::a_new_windows_initial_about_blank_has_its_openers remote_frame::a_child_made_local_again`、`cargo test -p browser --test it cross_origin_isolation` |
| `SharedArrayBuffer` | 在 agent cluster 裡共用同一塊記憶體：isolated 頁面和它的 dedicated worker（`data:` 的也是）、同源的子 frame、自己的 `MessageChannel`；跨源的子 frame 收到 `messageerror`；`structuredClone` 給同一塊記憶體的新 `SharedArrayBuffer`，一則訊息裡的每個各是自己的；存起來的（`history.pushState`）和沒有 capability 的 realm 送的丟 `DataCloneError`（Chrome 的訊息） | `cargo test -p browser --test it cross_origin_isolation`、`cargo test -p dom_js --test it shared_memory` |
| 計時器 | `TimeClamper`：精度的倍數（下面那個或下一個）、同一個時間結果一樣、不倒退、門檻有 jitter、負的時間照絕對值；「現在」和 time origin 各自 clamp 再相減（整數微秒）；剩下的時間往下取整、不超過 | `cargo test -p dom_api --lib time_clamper` |
| WPT | `html/cross-origin-embedder-policy/`、`html/infrastructure/safe-passing-of-structured-data/shared-array-buffers/` 照預期（缺的功能照原因標成預期的失敗，會逾時的停用）；COOP 的 `coep-*`、`hr-time`、structured clone、`workers/`、`fetch/http-cache/credentials.tentative` 照新的結果 | `python3 scripts/test.py wpt html/cross-origin-embedder-policy html/infrastructure/safe-passing-of-structured-data/shared-array-buffers` |

## 做過的檢查

- **新的測試**：
  - `net`：`cross_origin_embedder_policy` 的解析、`corp` 的四個、`http_cache::key::a_hop_without_credentials_is_kept_apart`、`same_origin_with_coep_is_same_origin_plus_coep`；整合測試 `embedder_policy` 的五個（`credentialless` 不送不存 cookie、redirect 經過別的 origin、CORS 照舊、`require-corp` 擋沒有 CORP 的、拿不到帶 credentials 存下的 cache）。
  - `browser`：`render_process_host` 的 `check_request` 帶 COEP、`a_workers_script_is_checked_by_its_owners_embedder_policy`（含 blob 的 maker）、`a_blob_urls_policy_container_is_its_makers`、`a_renderer_takes_loaders_of_its_isolation_alone`；`site_info::isolation_is_part_of_the_site`；COOP 的表（五個值）；整合測試 `cross_origin_embedder_policy`（繼承的七種文件和子 frame 的 COOP、上一頁、彈出視窗、`no-cors` 的載入、不安全的 context、iframe 的兩項檢查、別的分頁做的 blob URL、worker 的 COEP 五種，含別的 frame 做的 blob URL）和 `cross_origin_isolation`（每個 realm 的 capability、`origin`、精度、`Atomics.wait`、`SharedArrayBuffer` 一致；彈出視窗在 isolated group 裡；記憶體在 agent cluster 裡共用）。
  - `dom_api`：`time_clamper` 的六個。`dom_js`：`conditional_features` 的三個、`shared_memory` 的三個、`window_open::a_new_windows_initial_about_blank_has_its_openers_capability`、`remote_frame::a_child_made_local_again_has_its_parents_capability`。`shell`：`devtools::a_frame_tells_whether_it_is_cross_origin_isolated`。
- **做到一半的設計改變**（`README.md` 的「已決定的事項」，寫了理由）：
  - 子 frame 的文件的 COOP 從「一律沒有」改成最上層文件的（同源時）：第 2 步跑 COOP 的 WPT，`navigate-to-aboutblank` 退步：isolated 頁面裡同源的 iframe 把同源的 popup 導覽到 `about:blank`，那份 `about:blank` 繼承 iframe 沒有 COOP 的 container，隔離狀態和 popup 的鎖不同，換了 `BrowsingInstance`。照 Chromium 改，初始 `about:blank` 和 `javascript:` URL 的文件也是。
  - `Event.timeStamp` 在事件的 `flags` 的一個 bit 記 capability（記 time origin 和 capability 兩個欄位讓 `Event` 從 48 bytes 變成 56，`dom` 的 `an_event_fits_its_slot` 抓到）；idle 的 deadline 照 Blink 存原始的（第一版 clamp 它，jitter 進位時 timeout 跑的 callback 的 `timeRemaining()` 是 0.1）。
  - callback 經過 context 的 global 找 realm（建好、裝功能的當下，新的 context 還沒登記進 frame 的清單）；capability 是建 window 的參數（已決定的事項第 9、10 條）。
  - blob URL 的 worker 的 COEP 從「照 owner」改成照做出那個 URL 的文件或 worker（HTML、WPT 的 `dedicated-worker.https.html`、Chrome）；HTTP cache 照 credentials 分開（已決定的事項第 3、13 條，第 3c 步匯入 WPT 時找到）。
  - clippy 的大小檢查：`SiteInfo` 多了隔離的 origin，`set_site_info` 的 `Err` 改成 `Box<SiteInfo>`；`SerializedMessage` 和 `WorkerStart` 的 agent cluster 是 `Box`（帶記憶體的訊息、建 worker 都少）。
- **mutation test**：`mutants-1a.toml`（12 條）、`1b`（14）、`1c`（9）、`1d`（9）、`2`（26）、`3a`（13）、`3b`（10）、`3c`（5），全部抓到：
  - 第一次沒抓到的：「`about:blank` 不繼承」（測試裡的是初始 `about:blank` 的 fragment 導覽，沒換文件）、「`data:` 的文件用回應的 container」（同一個函式裡算了兩次）、「子 frame 的文件 commit 時沒設 capability」（測試裡同源的子 frame 都沿用初始 `about:blank` 的 window），都補了測試。
  - 第 1 步時等價的「blob URL 的 worker 腳本不檢查」（那時 blob 的 worker 一律用 owner 的 COEP）在第 3c 步改照 maker 之後抓得到了（`mutants-3c.toml` 的第五條），`docs/test-gaps.md` 的那一條拿掉。
  - 後面的段落讓前面的 spec 對不上時照新的程式改寫重跑（`1b` 四條、`2` 三條、`3b` 三條）。
  - 測不到的：agent cluster 的群組那一半（machopo 沒有跨群組送訊息的路），記在 `docs/test-gaps.md`。
- **rusty_v8 的 fork**：`c01e88b`（`machopo: SharedArrayBuffer per context`）、release `machopo-v152.2.0-32`。綁定在本機 `ci.py v8` 編的 V8 上測過就 push、打 tag（已決定的事項第 11 條；這台機器的 fork remote 是 HTTPS、沒有憑證，用 SSH 的網址 push）。Linux 的 release 和 debug、Windows 和 macOS 的 release 編好；macOS 的 debug 三次都沒派到 runner（GitHub：「The job was not acquired by Runner … even after multiple attempts」），重跑中，編好之前 macOS 上 `V8_FORCE_DEBUG=1` 的 build 下載不到。連結下載的 prebuilt（`RUSTY_V8_MIRROR_TAG=machopo-v152.2.0-32`）跑過整個 workspace。fork 裡 build 產生的 `gen/…sum` 照 tag 重寫，不是這份的改動。
- **WPT**：
  - 意外通過、更新了預期的：第 2 步之後 COOP 的 `coep-*` 和 `no-https` 的 `crossOriginIsolated`、`coep-navigate-popup`、`hr-time` 的 `clamped-time-origin`、`timing-attack`，六個 `Growable SharedArrayBuffer`（測試要 `crossOriginIsolated` 是 `false`，原本是 `undefined`）；第 3b 步之後 `workers/` 的三個（用 `SharedArrayBuffer` 看 worker 是不是平行在跑）；第 3c 步之後 `fetch/http-cache/credentials.tentative` 的四個（Chrome 不通過）。
  - 匯入的兩個目錄 126 個測試：一開始 36 個整份通過；照 Chrome 修了 blob 的 worker 的 COEP 和 cache 之後，剩下的失敗都是 machopo 缺的東西（Reporting API、service worker、shared worker、Cache Storage、`BroadcastChannel`、IndexedDB、Notifications、`isSecureContext`、`innerText`、`filesystem:`、`<video>`、`WebSocket`、iframe 的 `javascript:` `src`、`<img crossorigin>`、iframe 的 `allow` 和 `Permissions-Policy` header、tentative 的 `self.crossOriginEmbedderPolicy`），或記在 `docs/limitations.md` 的差異（header 值裡單獨的 CR、`data:` 的 iframe 的 capability、isolated 的群組裡 `document.domain`），每個 `.ini` 寫了原因，會逾時的停用。Chromium 的 baseline：`window-domain-failure` Chrome 也失敗。
- **不穩定的測試**（查過）：
  - 頁面看到的時間有 jitter 之後，寫死 clamp 之後的值的測試只在某些 secret 下失敗（每次執行的 secret 不同）：`shell` 的 `navigation_timing::the_entry_of_a_redirected_load`（`navigationStart` 和 `timeOrigin` 剛好差 1 ms，約 5%）、`dom_api` 的 `animation_frame` 兩個和 `intersection` 一個（少算了 time origin 那一格）、`dom_js` 的 `performance`、`intersection_observers`、`time_clamper` 的單元測試；改成照範圍比，和時間有關的測試各重跑 10 到 40 次都過，寫進 `docs/testing.md` 的「寫測試時避開不穩定」。
  - `shell` 的 `browser_view::the_page_before_shows_till_another_sites_renderer_draws_if_the_user_acted_on_it`（RFC 0124 的）：`until_pixel` 在讀像素的那次 `draw()` 裡收到新 sink 的第一個 frame 時，Browser 的通知留在佇列裡沒交給 view。修了測試；`main` 同時也用同樣的方式修了（`until_pixel` 結束時把佇列交給 view），merge 前 rebase 時留下 `main` 的。
  - 和這份無關、單獨重跑都過的：`browser` 的 `window_open::new_window_in_shares_host_sets_initial_loader_and_carries_name_across_swap`、`cookies::a_profiles_http_cache_outlasts_its_storage`；`shell` 的 `renderer_sandbox::a_renderer_process_has_only_the_listed_part_of_its_browsers_environment`（RFC 0143 記過，`main` 上的 `eeafe2d1` 修了：讀 renderer 的 `/proc` 之前 Browser 留著）；WPT 的 `fetch/api/basic/keepalive.any.html` 的 `pagehide` 那一項（單獨跑三次都過）。
- **merge 前 rebase 到 `main`**（RFC 0144 的三段、0146 的接受、兩個測試的修正）：衝突在 `frame_tree` 的 import、`dom_api` 的匯出、`browser_view` 的測試和 `docs/architecture.md`、`rfcs/README.md`，都是兩邊各加了東西；0144 新加的 `frame_tree` 測試照第 1 步改過的 `committing_on` 傳 `PolicyContainer`；`mutants-1d.toml` 的一條照第 3c 步改過的 worker 的 local scheme 改寫重跑，抓到。下面的檢查是 rebase 之後重跑的。
- **跑過的檢查**（2026-12-01，Linux，連結 prebuilt 的 V8）：`cargo test --workspace --no-fail-fast`（rebase 之前 5458 個、之後 5500 個通過，0 個失敗）、`cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`sanity.py` 的 deps、spans、boundary、unsafe、tests、numerics、docs；相關的 WPT 目錄（上面那些和 `fetch/http-cache`、`fetch/api/basic`、`fetch/api/request`、`fetch/cross-origin-resource-policy`、`hr-time`、`navigation-timing`、`performance-timeline`、`user-timing`、`intersection-observer`、`requestidlecallback`、`dom/events`、`webmessaging`）沒有非預期的結果。整套的 `wpt`、`wdspec`、`reftest`、`scenarios` 由 CI 跑；這份沒動到 GC，不用 `matrix`、`fuzz`。
