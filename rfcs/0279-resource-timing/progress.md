# RFC 0279 的進度：Resource Timing

<!-- 設計理由寫在 README.md，查證寫在 details.md，目前仍然成立的限制寫在 docs/limitations.md。 -->

開始日期：2026-12-28

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 1a 問 Chrome 不確定的行為（`details.md` 的「問 Chrome 的結果」） | ✅ | 2026-12-28 |
| 1b 兩個 buffer 的方法 | ✅ | 2026-12-28 |
| 1c `net` 的兩個時刻：輪到請求、TLS 開始 | ✅ | 2026-12-28 |
| 1d `net` 判斷 TAO，快取分三種 | ✅ | 2026-12-28 |
| 1e window 的子資源有 `resource` 的 entry | ✅ | 2026-12-28 |
| 2 worker、`Server-Timing`、`toJSON()`、`navigationId`、`EventSource` | ✅ | 2026-12-29 |
| 3 iframe | ✅ | 2026-12-29 |

## 驗收

| 領域 | 項目 | 怎麼驗證 |
| --- | --- | --- |
| `net` | TLS 開始是 TCP 連上的那一刻，新連線接回上次的 session 時也記得到；排隊等連線的請求，輪到才算送出 | `cargo test -p net --test it timing::` |
| | 同源、`*`、列出 origin 才算同意，每一跳都要；跨源轉址之後是 `null` | `cargo test -p net --test it timing_allow`，`cargo test -p site timing_allow` |
| | 直接用快取的和問過伺服器的分得開，存著的大小是對的 | `cargo test -p net --test it http_cache` |
| buffer | 滿了、在事件裡清掉或加大、放不下的丟掉、observer 知道丟了幾筆 | `cargo test -p dom_js --test it performance::` |
| entry | 每一種載入的 `initiatorType`；`data:`、`blob:` 沒有 | `cargo test -p shell --test it resource_timing::` |
| | `load`、`error`、`readyState` 4、`abort`、`timeout` 的 listener 和 `text()` 之後就查得到；時間、大小、status、型別 | 同上 |
| | 每一條結束的路：取消、逾時、連不上、收到一半斷掉、被擋下、同步 XHR、媒體 | 同上 |
| | 跨源的照 `Timing-Allow-Origin` 和 CORS 藏；轉址；`redirect: "manual"` | 同上 |
| | 從 HTTP 快取來的；別的文件載入過或正在載入的圖片和字型 | 同上 |
| | 讀不到的樣式表要的圖片和字型沒有 entry；`renderBlockingStatus` | 同上 |
| | 型別照 MIME Sniffing 縮寫、`contentEncoding`、時間的補法 | `cargo test -p renderer --lib resource_timing` |
| worker | worker 裡的每一種載入，每一條結束的路；`importScripts()` 和同步 XHR 返回時就查得到 | `cargo test -p shell --test it resource_timing::a_worker` |
| | 主腳本和靜態 `import` 的算開它的那一方的，巢狀的算外層 worker 的；載入失敗的主腳本、SharedWorker 的沒有 | 同上，`cargo test -p renderer --lib worker_thread` |
| `EventSource` | 每一次連線一筆，每一條結束的路；轉址；被 CSP 擋下的 | `cargo test -p shell --test it resource_timing::each_connection`，`cargo test -p renderer --lib eventsource` |
| `Server-Timing` | 解析的每一種寫法；子資源和文件的；沒過 TAO 的是空的 | `cargo test -p site server_timing`，`cargo test -p shell --test it resource_timing::a_server_says` |
| `toJSON()`、`navigationId` | 每一種 entry 的成員和順序；同一份文件的都一樣，worker 的是 0 | `cargo test -p dom_js --test it performance::` |
| iframe | 父文件看到什麼：同源、跨源有沒有同意、每一種轉址；在 `load` 之前；時間 | `cargo test -p shell --test it resource_timing::an_iframes_document`，`cargo test -p browser --lib a_parent_` |
| | 每一條結束的路：載入失敗、被擋下、204、body 斷掉、換掉、移掉、停止；不是父文件要的沒有 | `cargo test -p shell --test it resource_timing::` 的 `an_iframe_that_shows_no_document`、`only_what_the_iframe_asks_for`、`a_fragment_of_another` |
| | 沒有同意的，Browser 不送，不管父文件的 renderer 做什麼；送的比 iframe 的 `load` 早 | `cargo test -p browser --test it resource_timing::` |
| WPT | `resource-timing/`、`server-timing/`、`navigation-timing/`、`performance-timeline/`、`user-timing/`、`hr-time/`、`preload/modulepreload.html` | `python scripts/test.py wpt <目錄>` |

## 做過的檢查

### 第 1 段

2026-12-28 到 12-29，Windows 11。

**測試**

| 跑了什麼 | 結果 |
| --- | --- |
| `cargo test --workspace` | 10,755 條過，12 條略過，3 條沒過。一條是新測試自己數錯要等幾筆（`each_kind_of_load_says_who_asked` 等 22 筆，應該是 23 筆），改了；另外兩條有時限（`browser` 的 `a_video_looks_the_same_whichever_process_decodes_it`、`shell` 的 `a_session_with_a_hung_page_ends_in_time`），當時同一台機器還在編譯，機器空出來後 3 條各跑 5 次都過 |
| clippy、`cargo fmt --check`、`sanity.py` 的八項、`protocol_overview.py --check` | 全過 |
| `test.py boundary`，再加 `--explore 20` | 84 個情境和 20 個新的 seed，都和預期一樣 |
| `test.py players` | 21 項全過 |

**WPT**

| 目錄 | 結果 |
| --- | --- |
| `resource-timing/`，169 份 | 56 份全過，1,179 項過了 647 項；沒過的在 `.ini` 各寫了缺什麼，多半是 worker、iframe 和還沒有的元素 |
| `performance-timeline/`、`navigation-timing/`、`user-timing/`、`hr-time/`、`preload/`、`css/cssom/` 和另外幾份用到 `resource` 的 entry 的 | 沒有變差的；7 份全過了，`preload/modulepreload.html` 只剩 text module 的 5 項 |

`performance-timeline/not-restored-reasons/abort-block-bfcache.window.html` 逾時、`css/cssom/cssstyledeclaration-registered-custom-properties.html` 通過，和 `.ini` 寫的不同；`main` 的程式也一樣，所以沒有改它們。

**mutation test**（`mutants-net.toml`、`mutants-js.toml`、`mutants-renderer.toml`、`mutants-shell.toml`）：166 條，164 條抓到，1 條讓測試停不下來，1 條沒有測試抓得到

- 一條（`dom_js` 的 `event: for ever`：buffer 滿的事件一直發）讓測試停不下來，600 秒後結束，算抓到。
- 第一輪沒抓到、補了測試的：`net` 3 條（問過伺服器的那一份、TLS 的 session、WebSocket 的 ALPN）、`renderer` 7 條（藏起來的 `fetchStart`、304 和 manual、型別、查了名稱卻用現成的連線、導覽還沒結束和它的型別與協定）、`shell` 2 條（同一份文件的兩條 `@font-face`、收到一半的聲音換掉來源）。
- 2 條弄壞的是多餘的程式，拿掉了：body 讀到結尾時再找一次結束的載入（網路收完時就有了），還有替 script 標一次 `initiatorType`（送出時本來就標）。
- 1 條查出和 Chrome 不同：iframe 移掉或換頁時，還在路上的載入在它原來的 `performance` 裡沒有 entry。改成有，補了測試。
- 1 條沒有測試抓得到，寫在 `docs/test-gaps.md`：同步 XHR 沒有得到 Browser 的回答。

**效能**：release，`main` 和這一段輪流各跑 8 次，每種從本機的伺服器載入很多個很小的檔案，中位數：

| 種類 | `main`，每個載入（ms） | 這一段（ms） |
| --- | --- | --- |
| 圖片 | 0.100 | 0.092 |
| script | 0.101 | 0.099 |
| 樣式表 | 0.098 | 0.099 |
| `fetch()` | 0.097 | 0.090 |
| XHR | 0.096 | 0.091 |

差別都在每次跑的上下之內，看不出變慢。

renderer 的記憶體在載入幾千個之後多 3 到 13 MiB（那個頁面跑完是 71.4 和 81.7 MiB）。不是洩漏：`fetch()` 和 XHR 各載入 40,000 個，每 5,000 個強制 GC 一次，開頭之後兩邊每個載入都只長 0.2 到 0.3 KB。多的是兩次 GC 之間還沒回收的 entry，每個載入約 1 KB；一百多個載入的網頁差不到 0.2 MiB。

**在真的網站上**：GitHub 的 `rust-lang/cargo`，載入後有 131 筆 entry；點資料夾 `benches`，頁面在同一份文件裡換過去，沒有例外（之前是 `TypeError`，沒有換頁）。

**再問 Chrome 之後改掉的**

- 沒人讀的 `fetch()`：第一次探測的伺服器對每個回應都送 `no-store`，得到的是 Chrome 只對它才有的行為。重問之後，`details.md` 的那幾列、README 的表和做法都改了：網路收完就有 entry，不等 script 讀，`CompletionStatus` 多了 `decoded_body_length`。
- 跨源 `no-cors` 的 `fetch()`：以前收到 header 就取消。現在和 Chrome 一樣載完，HTTP 快取因此留得住，entry 也有真正的結束時間。
- body 收到一半斷掉或解不開的：status 和收到的大小照給。
- parser 已經過了 `<head>` 時，`<head>` 裡的樣式表也是 `blocking`。

### 第 2 段

2026-12-29，Windows 11。

**測試**

| 跑了什麼 | 結果 |
| --- | --- |
| `cargo test --workspace` | 10,771 條過，12 條略過，4 條沒過，都看時間（`browser` 的 `viz_in_a_gpu_process_draws_a_clients_frames`，`shell` 的 `the_profiler_samples_the_pages_script`、`the_device_pixel_content_box`、`a_session_with_a_hung_page_ends_in_time`），當時同一台機器還在編譯；機器空出來後各跑 5 次都過。之後 mutation test 讓幾個測試多查了幾樣，改到的測試重跑都過 |
| clippy、`cargo fmt --check`、`sanity.py` 的八項、`protocol_overview.py --check` | 全過 |
| `test.py boundary`，再加 `--explore 20` | 84 個情境和 20 個新的 seed，都和預期一樣 |
| `test.py players` | 21 項全過 |

**WPT**

| 目錄 | 結果 |
| --- | --- |
| `resource-timing/`，169 份 | 71 份全過（第 1 段 56 份），1,179 項過了 707 項（第 1 段 647 項）；剩下的多半是 iframe 和還沒有的元素 |
| `server-timing/`（這一段加進清單），10 份 | 9 份全過，539 項都過；另一份要 service worker |
| `performance-timeline/`、`navigation-timing/`、`user-timing/`、`hr-time/`、`preload/modulepreload.html`，208 份 | 174 份全過，1,733 項過了 1,700 項；`abort-block-bfcache.window.html` 照樣逾時（見第 1 段） |
| `eventsource/`、`xhr/`、`workers/worker-performance.worker.js` | 都和預期一樣 |
| `workers/`、`fetch/api/`、`content-security-policy/` | 沒有變差的 |

`resource-timing/` 整個目錄最後跑了兩輪，都有 1 份和預期不同。第二輪的是 `buffer-full-eventually.html`：那個 machopo 的 GPU process 在測試開始前就沒了，machopo 跟著結束。第一輪的沒有留下是哪一份。它單獨跑兩次都過，表裡算它過。GPU process 為什麼沒了還不知道：它沒有留下訊息，Windows 也沒有 crash 的紀錄；這一段沒有動到 `viz`，同一天稍早的三輪都沒有發生過，中間隔著下面說的驅動程式逾時。再發生時要查。

**mutation test**（第 1 段的四份改過的地方跟著改，加上 `mutants-server-timing.toml`、`mutants-json.toml`、`mutants-worker.toml`）：跑了 227 條，225 條抓到，1 條讓測試停不下來（第 1 段的那一條），1 條沒有測試抓得到（也是第 1 段的，在 `docs/test-gaps.md`）。`mutants-net.toml` 只跑 body 長度的 3 條，其他 27 條弄壞的程式和守它們的測試沒有動

- 第一輪沒抓到、補了測試的 4 條：伺服器沒說 `Server-Timing` 的子資源拿到文件的、`dur` 後面沒有分隔就接著讀下一個、主腳本的 entry 比 worker 的第一則訊息晚、沒轉址的 `EventSource` 也有 `redirectEnd`。
- 第一輪有 7 條超過 600 秒的時限，不算抓到，重跑都抓到了。那時 8 份複本同時跑，這台機器的 AMD 驅動程式逾時了 8 次（Windows 的 `LiveKernelEvent` 141，04:23 到 05:05），7 條裡 6 條跑的時候碰上其中一次，另一條那時同時在編譯別的；4 份以下時沒有發生過。之後同時跑會畫圖的測試不要超過 4 份。
- 1 條弄壞的是多餘的程式，拿掉了：worker 讀到 `fetch()` 的 body 結尾時再找一次結束的載入（只有替 DevTools 記錄時才會等到那時，worker 不記錄）。

**效能**：release，`main` 和這一段輪流各跑 30 次，worker 從本機的伺服器載入很多個很小的檔案，中位數（分三輪，列的是三輪的範圍）：

| 種類 | `main`，每個載入（ms） | 這一段（ms） |
| --- | --- | --- |
| `fetch()` | 0.107 | 0.106 到 0.109 |
| XHR | 0.099 到 0.101 | 0.095 到 0.100 |
| 同步 XHR | 0.193 到 0.200 | 0.195 到 0.201 |
| `importScripts()` | 0.204 到 0.208 | 0.198 到 0.207 |

三輪的差別有正有負，看不出變慢。renderer 的記憶體在載入 3,800 個之後多 4 到 5 MiB，和第 1 段一樣是還沒回收的 entry：XHR 和同步 XHR 各載入 120,000 個，兩邊都一路長到 V8 回收，再回到 75 到 90 MiB。

**做的時候才發現的**

- 跨源 `no-cors` 的 `fetch()`，伺服器給了 `Timing-Allow-Origin` 時，Chrome 的 `decodedBodySize` 是真的大小，machopo 是 0：body 沒有交給任何人，沒有人數過。改成 `net` 讀的時候就數。
- `xhr/send-redirect.htm` 整個目錄一起跑時偶爾有 1 項失敗，和這一段無關：測試的伺服器對 304 也送了 body，留在連線裡的 byte 被下一個請求讀到。`.ini` 標成偶爾失敗，寫了原因。

### 第 3 段

2026-12-29，Windows 11。

**測試**

| 跑了什麼 | 結果 |
| --- | --- |
| `cargo test --workspace` | 10,779 條過，13 條略過，2 條沒過，都看時間（`browser` 的 `viz_in_a_gpu_process_draws_a_clients_frames`，`net` 的 `clear_site_data_cookies_drops_queued_reports_for_matching_storage_key`，見下面），當時同一台機器還在編譯；各單獨跑 5 次都過，機器空出來後兩個 crate 整套再跑一次也都過 |
| clippy、`cargo fmt --check`、`sanity.py` 的八項、`protocol_overview.py --check` | 全過 |
| `test.py boundary`，再加 `--explore 20` | 84 個情境和 20 個新的 seed，都和預期一樣 |

**WPT**

| 目錄 | 結果 |
| --- | --- |
| `resource-timing/`，169 份 | 88 份全過（第 2 段 71 份），1,179 項過了 881 項（第 2 段 707 項） |
| `performance-timeline/`、`navigation-timing/`、`user-timing/`、`hr-time/`、`server-timing/`、`preload/modulepreload.html`、`the-iframe-element/`、`x-frame-options/`，和 CSP 的 `frame-src/`、`frame-ancestors/`、`child-src/`，356 份 | 2,597 項過了 2,541 項；11 份和預期不同，都不是這一段造成的 |

`resource-timing/` 裡和 iframe 有關、還沒過的，缺的都是別的東西：`<object>`、`<embed>` 和 `<frame>`，`<meta http-equiv=refresh>`（iframe 的文件靠它換頁），`csp` 屬性，下載。`iframe-with-download.html` 之前是因為 iframe 都沒有 entry 才過的，現在不過：machopo 沒有下載，把檔案當成文件。

和預期不同的 11 份，換成 `main`（`959d052f`）的 machopo 再跑一次來比：

- 10 份的結果和 `main` 一樣，是預期值過時（8 份比預期好），沒有在這裡更新。
- `iframe_sandbox_allow_top_navigation_by_user_activation_with_user_gesture.html` 有時候逾時：WebDriver 點 iframe 裡的按鈕時得到 `element click intercepted`。兩邊各單獨跑 4 次，`main` 4 次都逾時，這一段逾時 3 次，所以原來就是這樣。

**mutation test**（`mutants-frame-timing.toml`、`mutants-frame-browser.toml`、`mutants-frame-renderer.toml`、`mutants-frame-shell.toml`）：66 條全部抓到

- 第一輪沒抓到、補了測試的 4 條：在別的 origin 連著轉址兩次；經過別的 origin 再到第三個；子文件自己要的 204；沒有同意的 entry 的結束和開始是同一刻。
- `renderer` 的 `resource_timing.rs` 這一段重新分過函式，前兩段的 `mutants-renderer.toml` 和 `mutants-server-timing.toml` 裡弄壞它的 46 條，對不上的改過之後全部重跑，都抓到了。前兩段的其他條沒有重跑，它們弄壞的那幾行沒有動。

**效能**：release，`main` 和這一段輪流各跑 20 次，頁面載入很多個很小的 iframe（一次 6 個，`load` 之後就拿掉），中位數（分兩輪，列的是兩輪的範圍）：

| iframe 的文件 | `main`，每個載入（ms） | 這一段（ms） |
| --- | --- | --- |
| 同源 | 1.263 到 1.286 | 1.282 到 1.298 |
| 別的 site，沒有 `Timing-Allow-Origin` | 5.463 到 5.510 | 5.188 到 5.262 |
| 別的 site，有 `Timing-Allow-Origin` | 5.152 到 5.287 | 5.240 到 5.467 |

同源的每個多 0.01 到 0.02 ms（1% 到 1.5%），兩輪都是；應該是 Browser 給父文件的一則訊息和多出來的那筆 entry，沒有再細分。別的 site 的一增一減，比每次之間的差別（最多差到 3 ms）小得多，看不出變化。renderer 的記憶體沒有變多。

**做的時候才發現的**

- 整個 workspace 和別的編譯一起跑時，`net` 的 `clear_site_data_cookies_drops_queued_reports_for_matching_storage_key` 失敗一次：它要在 100 ms 內做完一個請求，不然還沒清掉的報告就先送出去了。單獨跑 5 次都過，和這一段無關，沒有改它。
- 網址裡帶帳號密碼的 iframe，Chrome 不載入，machopo 會。原來就是這樣，寫進 `docs/limitations.md`。
