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
| 2 worker、`Server-Timing`、`toJSON()`、`EventSource` | | |
| 3 iframe | | |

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
| WPT | `resource-timing/`、`navigation-timing/`、`performance-timeline/`、`preload/modulepreload.html` | `python scripts/test.py wpt <目錄>` |

## 做過的檢查

第 1 段，2026-12-28 到 12-29，Windows 11。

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

**留給第 2 段的**：worker 裡跨源 `no-cors` 的 `fetch()` 還是收到 header 就取消（`worker_thread.rs`）。
