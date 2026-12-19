# RFC 0239 的進度：CSP 抓資源的 directive

<!-- 怎麼更新見 docs/README.md 的「完成一步時」和「一份 RFC 做完時」。設計理由寫在 README.md，目前仍然成立的限制寫在 docs/limitations.md。 -->

- 開始日期：2026-12-19
- 完成日期：2026-12-19
- 驗證平台：Linux（Fedora 45，x86_64，Ryzen AI 9 HX 370，24 核、62 GiB），Rust 1.99.0；macOS 和 Windows 沒有跑

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 1. 文件裡的子資源：表、`script-src-elem`（含 nonce 和 `'strict-dynamic'`）、`style-src-elem`、`font-src`、`connect-src`，請求之前和 renderer 跟的轉址 | ✅ | 2026-12-19 |
| 2. Browser 跟的轉址，和違規送回 renderer | ✅ | 2026-12-19 |
| 3. worker | ✅ | 2026-12-19 |
| 4. 導覽；收 WPT；收尾 | ✅ | 2026-12-19 |

## 驗收

照 `README.md` 的「動機」的六個目標。mutation test 的結果在下面「做過的檢查」；spec 已刪，要看的話在 git 的歷史裡。

### 目標 1：文件的每一種子資源請求在送出之前照它的 directive 查

| 項目 | 怎麼驗證 |
| --- | --- |
| 一種請求問哪個 directive（含 fallback）；nonce 只放行 script 和 stylesheet；`'strict-dynamic'` 看 parser 插入與否；`'self'` 照 CSP3 的規則（含 `ws:`、`wss:`） | `site` 的 `csp::tests`；`'self'` 的案例照 Blink 的 `CSPSourceMatchesAsSelf` |
| script（classic、module 和它 import 的、`import()`、`modulepreload`）被擋時不送出、`error` 事件、違規的事件和 console；nonce 和 `'strict-dynamic'` 放行 | `dom_js` 的 `csp.rs`；WPT 的 `script-src/`、`script-src-attr-elem/` |
| 請求帶的 nonce 和 parser 的標記：parser 的、script 插入的、module 的 graph、`import()`（classic 的從 host-defined options）、`modulepreload`、wasm 文件的 script、event handler 的 | `dom_api` 的 `module.rs` 和 `scripts.rs`；`dom_js` 的 `scripts.rs`、`document_write.rs` |
| `<link>` 的 stylesheet 被擋時交給 host 當成失敗、失敗之前照樣擋著 script 和 render | `dom_api` 的 `link_style.rs`；WPT 的 `style-src/` |
| `fetch()`、XHR（同步和非同步）、beacon、`EventSource`、`WebSocket` 被擋時不送出、照各自的方式失敗 | `dom` 的 `csp.rs`；`dom_js` 的 `csp.rs`；WPT 的 `connect-src/`、`default-src/` |
| 字型在共用的快取之前查 `font-src`，report-only 的只回報 | `renderer` 的 `web_fonts.rs`；`shell` 的 `devtools_log.rs`（WPT 的 `font-src/` 還失敗：沒有文字用的 face 不載入，見 `docs/limitations.md`） |

### 目標 2、3：worker 的請求照 worker 自己的 policy 查；worker 的腳本照建立者的 `worker-src` 查

| 項目 | 怎麼驗證 |
| --- | --- |
| `new Worker`、`new SharedWorker` 的腳本照建立者的 `worker-src` 查（fallback、`'strict-dynamic'`）；被擋的不送 Browser、照腳本拿不到失敗，違規在建立者那裡 | `site` 的 `csp::tests`；`dom_js` 的 `worker.rs`；`renderer` 的 `render_thread.rs`；WPT 的 `worker-src/` |
| worker 自己的請求（`fetch()`、XHR、`importScripts()`、`import()`、`EventSource`、`WebSocket`）照它自己的 policy 查，請求前和 worker thread 跟的轉址；違規在 worker 的 global 上，console 由它的 thread 印 | `dom` 的 `csp.rs`；`dom_js` 的 `worker.rs`；`renderer` 的 `worker_thread.rs`；WPT 的 `inside-worker/`、`securitypolicyviolation/inside-*-worker.html`、`connect-src/` 的 worker 的 |
| module worker 的靜態 import 照建立者的 policy（`worker-src`）在送出前和轉址時查，違規交給建立者（dedicated 的經它的 thread，shared 的經 Browser 給建立它的那個連線）；`import()` 照 worker 自己的 | `renderer` 的 `worker_thread.rs`；`browser` 的 `shared_worker.rs`；`dom_js` 的 `worker.rs`；WPT 的 `workers/modules/*-import-csp.html` |

### 目標 4：轉址的每一跳都查，不准的不跟

| 項目 | 怎麼驗證 |
| --- | --- |
| renderer 跟的轉址照請求的種類和 metadata 查 | `dom` 的 `csp.rs`；`shell` 的 `devtools_network.rs`（`Network.loadingFailed` 的 `blockedReason` 是 `csp`） |
| `net` 在告訴對方或自己跟之前問轉址的檢查，不准的以它的錯誤結束；放手時裝上的檢查問之後自己跟的（含正在等的那個） | `net` 的 `redirects.rs` |
| Browser 自己跟的轉址照文件的 policy 查：同步 XHR 的違規跟著回答、`EventSource` 的在載入結束之前送、keepalive 的在 client 走了之後查且不說；被擋的不跟；source 的 path 在轉址後不算；renderer 跟的不在這裡查 | `browser` 的 `render_process_host.rs` 的測試 |
| Browser 跟的 worker 主腳本的轉址照建立者的 policy 查（`worker-src`），違規交給建立者；worker 的 `EventSource` 照 worker 自己的 | `browser` 的 `render_process_host.rs`、`shared_worker.rs` 的測試 |

### 目標 5：子 frame 的導覽照 parent 的 `frame-src`，表單照發起者的 `form-action`

| 項目 | 怎麼驗證 |
| --- | --- |
| `frame-src` fallback 到 `child-src`、`default-src`，`form-action` 沒有 fallback；被擋的 URL：`frame-src` 的是轉址後的、和 parent 不同源時只留 origin，`form-action` 的是轉址前的；console 的字照 Chromium 的 network service；事件的 `blockedURI` 照 Blink 的 `StripURLForUseInReport` | `site` 的 `csp::tests`；WPT 的 `frame-src/`、`child-src/`、`form-action/` |
| Browser 在導覽開始和每一跳轉址時用開始時的 policy 查，report-only 的先：`frame-src` 不准的 commit 錯誤頁（iframe 發 `load`），`form-action` 不准的停下、不 commit（`NavigationAborted`），兩者都不准時 `frame-src` 的；GET、POST、別的 process 的 frame、`target=_blank` 的新分頁、別的分頁發起的 | `browser` 的 `content_security_policy.rs` 的五個導覽的測試 |
| renderer 把表單送出的導覽標成表單的（`BeginNavigation`、`CreateNewWindow`），script 和連結的不標；`javascript:` 的 action 在送出前查 `form-action` | `dom_js` 的 `form_submission.rs`、`window_open.rs`、`csp.rs` |

### 目標 6：每個違規都有 console 和 `securitypolicyviolation`，Browser 查到的也有

| 項目 | 怎麼驗證 |
| --- | --- |
| console 的訊息照 Chrome 的字 | `site` 的 `csp::tests`；`shell` 的 `devtools_log.rs` |
| 違規過界：欄位、截斷、URL 太長時丟掉、上限 | `protocol` 的 `content_security_policy.rs` |
| renderer 把違規說給發出請求的文件，連線已經不在的不說；同步 XHR 的答案經過 body 的收集也帶著 | `dom_js` 的 `csp.rs`；`renderer` 的 `task_queue.rs`；`shell` 的 `devtools_log.rs`、`devtools_network.rs`；WPT 的 `connect-src/` 的兩個 `redirect-to-blocked` |
| 導覽的違規以 frame 為對象送給 parent 或發起者的 renderer，那個 frame 在導覽期間換過文件就不送（frame tree 的文件序號，renderer 自己 commit 的也算）；別的分頁的發起者不比文件 | `browser` 的 `web_contents.rs`、`frame_tree.rs` 的單元測試和 `content_security_policy.rs`；`dom_js` 的 `csp.rs` |

### WPT

`content-security-policy/` 裡這份收的目錄（`tests/wpt/include.txt` 的註解寫了失敗的原因）：`connect-src/` 23/30（subtest 26/38）、`default-src/` 1/4（8/17）、`font-src/` 0/5、`script-src/` 44/90（109/203）、`script-src-attr-elem/` 4/8（6/10）、`style-src/` 24/42（57/87）、`worker-src/` 20/31（28/40）、`inside-worker/` 1/10（57/88）、`frame-src/` 11/12（16/17）、`child-src/` 9/9（14/14）、`form-action/` 13/13（13/13）、`navigation/` 0/6（1/29）。連同 RFC 0238 收的：415 個檔案裡 239 個整個過，935 個 subtest 過 596 個，1350 個結果沒有不在預期裡的。

還失敗的都不在這一份：

- inline、屬性、hash、`eval`、字串的 `setTimeout`、`javascript:` URL 的檢查（P3）；送出去的報告（R）；SRI（I）。
- service worker（`worker-src/` 的 11 個、`inside-worker/` 的 3 個）、Trusted Types、URL 的 hash、preload、`@import`、JSON 和 text module、WebTransport、audio worklet：machopo 沒有。
- `font-src/`：machopo 只在文字用到 face 時才載入它（`docs/limitations.md`）。
- `blockeduri-ws-wss-scheme.html`、`inside-worker/` 的 `WebSocket`：`blockedURI` 是 `ws:`、`wss:`，和 Chrome 一樣。
- `frame-src-cross-origin-same-document-navigation`：parent 把同網站、跨 origin 的 iframe 的 `src` 換成 fragment 時，renderer 自己做、不發 `popstate`，和 CSP 無關（`docs/limitations.md`）。

RFC 0238 留下的預期失敗過了、`.ini` 刪了或改了的：`generic/` 的五個和 `policy-inherited-correctly-by-plznavigate` 的 iframe 那一項，`blob/` 的四個（含 `frame-src-self-does-not-match-blob`），`securitypolicyviolation/` 的兩個 worker 的，`connect-src/` 的同步 XHR、`EventSource` 的 `redirect-to-blocked` 和三個 worker 的，`script-src/worker-importscripts`；`workers/modules/` 的 `dedicated-worker-import-csp`、`shared-worker-import-csp`（`workers/modules/` 25/25）；`navigating-across-documents/failure-check-sequence` 的三個「CSP 先於 XFO、COEP」。

## 做過的檢查

### mutation test

四段各一份 spec，最後一共 233 條：230 條抓到，3 條沒抓到（2 條等價、1 條測不到，都記進 `docs/test-gaps.md`）；每次跑完檔案都還原了（`target/mutate/originals/` 是空的）。

| 段 | 條數 | 第一次 | 沒抓到的和補上的 |
| --- | --- | --- | --- |
| 1（文件的子資源） | 101 → 100 | 84 抓到、14 沒抓到、3 編不過 | 下面 |
| 2（Browser 跟的轉址） | 32 | 30 抓到、1 沒抓到、1 編不過 | 轉址後 source 的 path 也算：測試的 policy 沒有帶 path 的 source，`browser` 的測試加了一個 |
| 3（worker） | 53 | 51 抓到、2 編不過 | 編不過的是 mutant 的 `drop` 推不出型別，寫明型別之後都抓到 |
| 4（導覽） | 48 | 43 抓到、3 沒抓到、2 編不過 | 下面 |

第 1 段沒抓到的 14 條：

- nonce 的比對裡多的「不是空的」：等價（解析器不會把空的 nonce 放進清單），把條件拿掉、mutant 刪了。
- `'self'` 沒有 scheme 時提早回傳：等價，留著，記進 `docs/test-gaps.md`。
- `'self'` 的升級要 `https:`／`wss:` 或 `http:`、port 一樣也算：補了 `ws:` 對 `ws:` 和不是預設 port 的升級的案例。
- `dom` 的請求和轉址不拿 metadata 去問：補了 `dom` 的測試。
- 被擋的 script 不記 metadata、執行中的 script 和 parser 的 inline script 不帶 parser 的標記、module 的 `import()` 不帶、inline module 的 graph 的根不帶、沒有 nonce 的 parser 的 script 不帶標記、長的 host-defined options 沒有 base URL：補了 `dom_js` 的測試（base URL 那條原本的測試 script 的 URL 和文件的一樣，分不出來）。
- 字型的違規不算要做的事（`has_queued_work`）：`renderer` 的測試改成只剩違規時也看。
- clippy 要 `queue_module` 少一個參數之後重寫的 wasm 的 script 不帶 metadata：補了 `dom_api` 的測試。

第 4 段：

- 別的分頁發起的表單（`InitiatedElsewhere`）的違規告訴誰（`initiator_state` 的 `reporter`）：原本的測試只有 `target=_blank` 的新分頁，走的是另一條路（`NewWindowParams`）；補了 `browser` 的 `a_form_of_another_tabs_is_asked_of_its_documents_form_action`。
- 停下的導覽告訴發出它的 renderer（`abort_navigation` 的 `begin.dropped()`，204 的那條路原本就有）：等價，沒回答的 `Responder` 丟掉時送 `RequestFailed`，renderer 對導覽的編號當成 `NavigationDropped`；記進 `docs/test-gaps.md` 的等價的那一節。
- 停下的導覽之後告訴 parent 遠端的子 frame 不再載入（同一處的 `sync_remote_frame_loading`，也是 204 原本就有）：走 renderer 的訊息和導覽的事件來的，外面的入口之後都會再告訴一次；只有 embedder 直接呼叫的 `begin_initiated_elsewhere_with` 之後沒有，要兩個分頁、一個跨 process 的子 frame 和兩個重疊的導覽才做得出來。記進 `docs/test-gaps.md` 的「能補、還沒補的測試空缺」。
- 編不過的兩條是 mutant 寫錯了（`collect` 推不出型別、match 少一支），改寫之後都抓到。

### 量測

`python3 scripts/bench.py ipc --against 739b9974`（RFC 0238 開始之前，程式和它一樣；比的是第 3 段結束時的工作目錄）。3 輪輪流跑，`fetch-body` 1.07 而且區間沒有重疊，單獨重跑 8 輪是 1.03（3555.6 對 3459.6 MiB/s，區間重疊）；其他 13 項在 0.98–1.04 之間，區間都重疊。沒有 CSP 的頁面量不出差別；有 CSP 的頁面沒有量。第 4 段的工作在每個導覽開始時（看有沒有要查的），不在子資源的路上，沒有再量。

### 找到的問題

- `'self'` 對同一個 host 的 `wss:` 不合（`https:` 的頁面的 `WebSocket` 被擋）：RFC 0238 照 network service 的比對做 `'self'`，那是 Browser 只問導覽時的寫法；改成 CSP3 的規則。
- WPT 的 `font-src/font-stylesheet-font-blocked` 逾時：CSP 在有文字用到那個 face 時是擋的；原因是 machopo 只在文字用到 face 時才載入它，記進 `docs/limitations.md`。
- RFC 正文說 module map 是文件之間共用的，不對：共用的是圖片的清單和每個 origin 的字型快取，module map 每個 realm 一個、在 CSP 之後才查；改了正文。
- 同時說 keepalive 的同步 XHR 或 `EventSource`，原本把它當成 keepalive、client 走之前都不查；改成先看同步和 `EventSource`。原本在 `check_request` 就做出轉址的檢查，有 policy 的文件的每個子資源都要多解析一次 URL；改成只帶 policy 的 `Arc`，用得到的載入才做。
- `<meta>` 剛加的 policy 由 UI thread 更新 Browser 那一份，請求在 IO thread 上開始，兩者沒有先後；記進 RFC 第 4 條的「還在的差異」和 `docs/limitations.md`。
- module worker 的靜態 import：RFC 原本寫「照 worker 自己的」，實作時照規範和 Chromium（`OutsideSettingsCSPDelegate`）改成建立者的 `worker-src`，經確認（已決定第 6 條）。
- `frame-src/frame-src-blocked-path-matching` 的 `blockedURI` 多了結尾的 `/`：事件照子資源的規則砍 URL，Blink 對別的 origin 的 frame 只給 origin 的序列化；加了 `strip_blocked_url_for_report`。
- Browser 的導覽的檢查找不到可以告訴的 frame 時整個跳過：實際上不會發生（那時也沒有 origin），改成照樣查、只是不說，和 Chromium 一樣。`check_navigation_csp` 對 `about:` 的 URL 直接放行的那一支執行不到（頁面只能導覽到 Browser 自己做的 `about:blank`、`about:srcdoc`，本來就不查），拿掉。
- 文件的過時：`docs/limitations.md` 說 DevTools 的 `Log` 沒有 CSP 的違規、`WebSocket` 和 `EventSource` 不支援 `connect-src`；`docs/architecture.md` 的 CSP 段落說只有圖片；都改了。
- 和這份無關、跑 WPT 時看到的過時預期：`fetch/metadata/generated/` 的五份（RFC 0228 之後就過了）、`textfieldselection/selection.html` 的 `scrollLeft`、`select-validity.tentative.html` 的 placeholder（連跑 3 次都過；這份只碰表單的送出和導覽，這兩個測試不送表單，是讀 diff 判斷的），`.ini` 刪了。`the-iframe-element/` 的 4 個 sandbox 下載的 tentative 測試和 `sandbox-inherit-to-blank-document-unsandboxed-frame.html` 不照預期，RFC 0187、0229 記過在沒有它們的改動的 build 上一樣，照它們的做法沒有動。
- rebase 到 RFC 0236、0240、0241、0242 之後的 `main` 時：RFC 0240 讓 `fetch(no-cors)` 也過 ORB，第 2 段的一個 `browser` 測試轉址之後的回應是 `text/event-stream`（ORB 一律擋的），改成 script，測試看的 CSP 的行為不變；RFC 0240 加的一處 `load.answer` 和兩個測試的 `LoaderParams` 照兩邊的改動補上，修正併回第 2、3 段的 commit，每個 commit 都編得過。WPT 的 `fetch/http-cache/basic-auth-cache-test.html` 在 `main`（`c2839932`）上一樣逾時：RFC 0240 擋下帶帳密的子資源，第一張圖不會載入；補了 `.ini`。

### 不穩定的測試

- `browser` 的 `navigation::oversized_window_name_and_iframe_name_cap_at_64kib_and_preserve_local_read` 單獨跑也大約四次錯一次（`main` 上一樣）。原因：它要 Browser 轉出 `"init"` 和 `""` 兩次改名，但 Browser 的 IO thread 在一個 frame 的改名還在往 UI thread 的路上時，只留最新的那個（RFC 0231 加的）；`""` 在 `"init"` 被處理之前到，就只看得到一則。改成兩種都接受，最後的名字照樣檢查；連跑 30 次都過。
- WPT 的 `content-security-policy/inheritance/history-iframe.sub.html` 在整批跑時一次不在預期裡：測試的 case 依序跑，blob 的那個不會結束，整個測試照預期逾時，逾時時剛好在跑哪一個看前面的跑得多快。`.ini` 把那兩個 subtest 標成 known intermittent、寫了原因。
- 新的 `browser` 測試（第 2 段的轉址、第 4 段的導覽）不靠時間差：keepalive 的等 `net` 的計數回到 0，導覽的等頁面的事件寫進 title，「沒有說」用之後一定會到的事擋住。

### 跑過的（最後一次，2026-12-19）

- rebase 到 `main` 之後：`cargo test --workspace --no-fail-fast` 71 個 binary，8491 個通過、2 個 ignored、1 個失敗（上面 ORB 的那個測試；改了之後 `browser` 的 lib 337 個都過）；`cargo clippy --workspace --all-targets -- -D warnings` 沒有訊息；`python3 scripts/test.py wpt` 跑 `content-security-policy/`、`workers/`、`fetch/`、`html/browsers/browsing-the-web/navigating-across-documents/`、`html/semantics/forms/`：16533 個結果，不在預期裡的只有上面的 `basic-auth-cache-test.html`。
- `cargo test --workspace --no-fail-fast`：71 個 binary，8446 個通過、2 個 ignored、1 個失敗：`browser` 的 `dom_storage::a_pages_local_storage_lasts_in_the_profiles_folder`（`docs/test-gaps.md` 記過的 `InUse`，單獨跑和重跑整個 `browser` 的 binary 都過）。`cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings` 沒有訊息；`sanity.py` 的八項都過；`protocol_overview.py --check` 說 `MESSAGES.md` 是新的。
- `python3 scripts/test.py browser fuzz`（`BeginNavigation`、`CreateNewWindow` 多一個欄位，Browser 多送一則訊息）：`renderer_message` 5 分鐘 163998 次、`compromised_renderer` 5 分鐘 52965 次，沒有失敗（第 2、3 段各跑過一次，也沒有）。
- `python3 scripts/test.py wpt` 跑 `content-security-policy/`、`html/semantics/forms/`、`html/browsers/browsing-the-web/navigating-across-documents/`、`html/semantics/embedded-content/the-iframe-element/`、`fetch/metadata/`：7414 個結果，不在預期裡的照上面處理之後，`content-security-policy/` 重跑沒有不在預期裡的。第 2、3 段跑過的 `xhr/`、`eventsource/`、`fetch/`、`workers/` 沒有不在預期裡的（除了上面過時的）。
- TLA+：`Bodies.tla` 描述的 `body_collector.rs` 在第 2、3 段改了（同步的答案多帶違規、測試的 initializer），模型只分訊息的種類和成功與否，不改，`sanity.py tla --update`。
- 視窗：看得到的只有被擋的 iframe 的錯誤頁（和其他被擋的 frame 一樣），`about:demo` 和情境沒有加。
- `reftest`、`scenarios`、`wdspec`、`matrix`、GC 的 `fuzz` 沒有在本機跑（每天的 CI 跑）。
