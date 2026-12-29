# RFC 0279 的進度：Resource Timing

<!-- 設計理由寫在 README.md，查證寫在 details.md，目前仍然成立的限制寫在 docs/limitations.md。 -->

開始日期：2026-12-28
完成日期：2026-12-29（Windows 11；macOS 和 Linux 沒有跑過，見「沒有做的」）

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

2026-12-28 到 12-29，Windows 11，i9-13900K、RX 7900 XTX。

### 測試

| 跑了什麼 | 結果 |
| --- | --- |
| `cargo test --workspace` | 10,779 條過，13 條略過，2 條沒過（`browser` 的 `viz_in_a_gpu_process_draws_a_clients_frames`，`net` 的 `clear_site_data_cookies_drops_queued_reports_for_matching_storage_key`）。兩條都看時間，當時同一台機器還在編譯；機器空出來後各單獨跑 5 次都過，兩個 crate 整套再跑一次也都過 |
| clippy、`cargo fmt --check`、`sanity.py` 的八項、`protocol_overview.py --check` | 全過 |
| `test.py boundary`，再加 `--explore 20` | 84 個情境和 20 個新的 seed，都和預期一樣（三段各跑一次） |
| `test.py players` | 21 項全過（第 1、2 段；第 3 段沒有動到影音） |

看時間的那幾條，在前兩段也只在機器忙的時候失敗過（`browser` 的 `a_video_looks_the_same_whichever_process_decodes_it`，`shell` 的 `the_profiler_samples_the_pages_script`、`the_device_pixel_content_box`、`a_session_with_a_hung_page_ends_in_time`），單獨跑 5 次都過，和這份無關，沒有改。`net` 的那一條要在 100 ms 內做完一個請求，不然還沒清掉的報告就先送出去了。

**在真的網站上**：GitHub 的 `rust-lang/cargo`，載入後有 131 筆 entry；點資料夾 `benches`，頁面在同一份文件裡換過去，沒有例外（之前是 `TypeError`，沒有換頁）。

### WPT

| 目錄 | 結果 |
| --- | --- |
| `resource-timing/`，169 份 | 88 份全過（做之前 7 份），1,179 項過了 881 項；沒過的在 `.ini` 各寫了缺什麼 |
| `server-timing/`（加進清單），10 份 | 9 份全過（做之前 2 份），539 項都過；另一份要 service worker |
| `performance-timeline/`、`navigation-timing/`、`user-timing/`、`hr-time/`、`preload/modulepreload.html`、`eventsource/`、`xhr/`、`workers/`、`fetch/api/`、`css/cssom/`、`content-security-policy/`、`the-iframe-element/`、`x-frame-options/` | 沒有變差的；第 1 段之後有 7 份全過了，`modulepreload.html` 只剩 text module 的 5 項 |

- `resource-timing/` 還沒過的，和 iframe 有關的缺的都是別的東西：`<object>`、`<embed>` 和 `<frame>`，`<meta http-equiv=refresh>`（iframe 的文件靠它換頁），`csp` 屬性，下載。`iframe-with-download.html` 之前是因為 iframe 都沒有 entry 才過的，現在不過：machopo 沒有下載，把檔案當成文件。
- **過時的預期**：`the-iframe-element/` 的 9 份和 `performance-timeline/` 的 1 份，在 `main` 上的結果本來就和 `.ini` 不同（8 份比預期好），收尾時更新了，沒過的寫上原因。其中 `abort-block-bfcache.window.html` 逾時的原因是這時才查的：解析到一半被 `window.stop()` 停下的文件，`location.href` 取代歷史紀錄，下一頁就沒有上一頁可以回。同一個頁面問過 Chrome，它會多一筆；規範是取代，寫進 `docs/limitations.md`。
- `iframe_sandbox_allow_top_navigation_by_user_activation_with_user_gesture.html` 有時候逾時：WebDriver 點 iframe 裡的按鈕時得到 `element click intercepted`，原因沒有找到。`main` 也是，標成偶爾逾時。
- `xhr/send-redirect.htm` 整個目錄一起跑時偶爾有 1 項失敗，和這份無關：測試的伺服器對 304 也送了 body，留在連線裡的 byte 被下一個請求讀到。`.ini` 標成偶爾失敗，寫了原因。
- `buffer-full-eventually.html` 在第 2 段失敗過一次：那個 machopo 的 GPU process 在測試開始前就沒了，machopo 跟著結束。原因還不知道（它沒有留下訊息，Windows 也沒有 crash 的紀錄），之前和之後都沒有再發生。

### mutation test

320 條（spec 在 `11299619` 的這個資料夾裡）：318 條抓到，1 條讓測試停不下來（`dom_js` 的 buffer 滿的事件一直發，600 秒後結束，算抓到），1 條沒有測試抓得到（同步 XHR 沒有得到 Browser 的回答，寫在 `docs/test-gaps.md`）。

後面的段改到前面弄壞過的程式時，那幾條改寫之後重跑；`net` 的 27 條只在第 1 段跑過，它們弄壞的程式和守它們的測試之後沒有動。

第一輪沒抓到、補了測試的 20 條：

- `net` 3 條：問過伺服器的那一份、TLS 的 session、WebSocket 的 ALPN。
- `renderer` 的子資源 7 條：藏起來的 `fetchStart`、304 和 manual、型別、查了名稱卻用現成的連線、導覽還沒結束和它的型別與協定。
- `shell` 的子資源 2 條：同一份文件的兩條 `@font-face`、收到一半的聲音換掉來源。
- worker 和 `Server-Timing` 4 條：伺服器沒說 `Server-Timing` 的子資源拿到文件的、`dur` 後面沒有分隔就接著讀下一個、主腳本的 entry 比 worker 的第一則訊息晚、沒轉址的 `EventSource` 也有 `redirectEnd`。
- iframe 4 條：在別的 origin 連著轉址兩次、經過別的 origin 再到第三個、子文件自己要的 204、沒有同意的 entry 的結束和開始是同一刻。

3 條弄壞的是多餘的程式，拿掉了：window 和 worker 讀到 body 結尾時再找一次結束的載入（網路收完時就有了），還有替 script 標一次 `initiatorType`（送出時本來就標）。1 條查出和 Chrome 不同：iframe 移掉或換頁時還在路上的載入，在它原來的 `performance` 裡沒有 entry，改成有。

**同時跑會畫圖的測試不要超過 4 份**：第 2 段 8 份複本同時跑時，這台機器的 AMD 驅動程式逾時了 8 次（Windows 的 `LiveKernelEvent` 141），7 條超過 600 秒，其中 6 條跑的時候碰上一次；重跑都抓到了。4 份以下時沒有發生過。

### 效能

release，和 `main` 輪流跑，頁面或 worker 從本機的伺服器載入很多個很小的檔案，取中位數。子資源每邊 8 次；worker 每邊 30 次、iframe 每邊 20 次，各分成幾輪，列的是每一輪的範圍。

| 每個載入（ms） | `main` | 做完 |
| --- | --- | --- |
| 圖片 | 0.100 | 0.092 |
| script | 0.101 | 0.099 |
| 樣式表 | 0.098 | 0.099 |
| `fetch()` | 0.097 | 0.090 |
| XHR | 0.096 | 0.091 |
| worker 的 `fetch()` | 0.107 | 0.106 到 0.109 |
| worker 的 XHR | 0.099 到 0.101 | 0.095 到 0.100 |
| worker 的同步 XHR | 0.193 到 0.200 | 0.195 到 0.201 |
| `importScripts()` | 0.204 到 0.208 | 0.198 到 0.207 |
| iframe，同源 | 1.263 到 1.286 | 1.282 到 1.298 |
| iframe，別的 site，沒有 `Timing-Allow-Origin` | 5.463 到 5.510 | 5.188 到 5.262 |
| iframe，別的 site，有 `Timing-Allow-Origin` | 5.152 到 5.287 | 5.240 到 5.467 |

- 子資源和 worker 的差別都在每次跑的上下之內，看不出變慢。
- 同源的 iframe 每個多 0.01 到 0.02 ms（1% 到 1.5%），兩輪都是；應該是 Browser 給父文件的一則訊息和多出來的那筆 entry，沒有再細分。別的 site 的一增一減，比每次之間的差別（最多差到 3 ms）小得多。
- **記憶體**：renderer 載入幾千個之後多 3 到 13 MiB，是兩次 GC 之間還沒回收的 entry，每個載入約 1 KB；一百多個載入的網頁差不到 0.2 MiB。不是洩漏：`fetch()` 和 XHR 各載入 40,000 個，每 5,000 個強制 GC 一次，開頭之後兩邊每個載入都只長 0.2 到 0.3 KB；worker 載入 120,000 個，兩邊都長到 V8 回收再回到 75 到 90 MiB。iframe 的沒有變多。

### 做的時候才發現的

- 沒人讀的 `fetch()`：第一次問 Chrome 時伺服器對每個回應都送 `no-store`，得到的是它只對 `no-store` 才有的行為，照著做的第一版被 WPT 抓出來。重問之後改成網路收完就有 entry。
- 跨源 `no-cors` 的 `fetch()` 以前收到 header 就取消。現在和 Chrome 一樣載完，HTTP 快取因此留得住，entry 也有真正的結束時間；它的 body 沒有交給任何人，解開壓縮後的大小由 `net` 讀的時候數（一開始是 0）。
- body 收到一半斷掉或解不開的：status 和收到的大小照給。
- parser 已經過了 `<head>` 時，`<head>` 裡的樣式表也是 `blocking`。
- 網址裡帶帳號密碼的 iframe，Chrome 不載入，machopo 會；原來就是這樣，寫進 `docs/limitations.md`。

### 沒有做的

- macOS 和 Linux 沒有跑過。這份沒有動到平台專屬的程式。
- `<meta http-equiv=refresh>` 不在這份的範圍，也還沒有哪份 RFC 要做；寫進 `docs/limitations.md`。
