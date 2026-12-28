# RFC 0275 的進度：V8 升到 16.0，打開它的 sandbox，之後跟著修正走

<!-- 設計理由寫在 README.md，支撐決定的查證和量測寫在 details.md，目前仍然成立的限制寫在 docs/limitations.md。 -->

開始日期：2026-12-27
完成日期：2026-12-28（Fedora 45，Ryzen AI 9 HX 370；Windows 11，i9-13900K、RX 7900 XTX；macOS 26.7.3，M4）

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 1. 兩個 fork 搬到 16.0（Linux） | ✅ | 2026-12-27 |
| 2. machopo 用上它（Linux），第一次量 Speedometer | ✅ | 2026-12-27 |
| 3. 三個平台都編得過（fork 的 CI 試編） | ✅ | 2026-12-27 |
| 4. 每天的 CI 提醒 V8 舊了 | ✅ | 2026-12-27 |
| 5. 打開 V8 的 sandbox，第二次量 Speedometer；release；Windows 和 macOS 一次測完 | ✅ | 2026-12-28 |

## 驗收

| 領域 | 項目 | 怎麼驗證 |
| --- | --- | --- |
| 修正 | V8 是 16.0 分支上最新的 | `python3 scripts/ci.py v8 --check` |
| | `CVE-2026-85046` 修好了 | V8 的 `regress-crbug-542403045.js` 做成一頁：舊的 `machopo` 失敗，新的過 |
| | V8 落後時每天的 CI 說得出來 | `python3 scripts/ci_v8_test.py`，每天的 CI 的 `v8-release` |
| V8 的內部 | 位置變了就編不過 | 把 `machopo_layout.h` 的 12 個常數改錯，12 個 `static_assert` 都失敗 |
| | V8 的原始碼還是論證假設的樣子 | `bindings` 的 build script 檢查的 17 段 |
| V8 的 sandbox | heap 被改壞時碰不到外面 | 手動，要帶 V8 測試用 API 的 machopo：`attack/run.py`，和 V8 的 `test/mjsunit/sandbox` |
| | 字串在別的 thread 改它時照樣是合法的 UTF-8；改壞的 wrapper、context 只拿得到同型別、活著的；scavenge 只清掉問的那一個參照 | `cargo test -p bindings`；context 的在 fork 的 `slots` |
| | renderer 的 process 的 sandbox 沒有多放行別的 | `cargo test -p shell --test it renderer_sandbox` |
| 配置器 | 位址重複使用、合併、清零、還給系統；沒有記憶體時不當掉；好幾個 isolate 同時用 | `cargo test -p bindings sandbox_allocator`、`buffer`、`out_of_memory` |
| 三個平台 | 測試全過；平常的網站開得了 | 下面的「三個平台」 |
| 快慢 | 升級和打開 sandbox 各差多少 | 下面的「效能」；Speedometer 每個 suite 的數字在 RFC 0012 的 `progress.md` |

## 做過的檢查

### 兩個 fork

- **`rusty_v8` 自己的測試**：release 443 項、debug（V8 的 `DCHECK` 全開）446 項都過。`test_api` 的 `isolate_drop_order` 和 `slots` 的 `clear_all_context_slots` 要分開跑：同一個 process 裡一個測試做 snapshot、另一個有別的 isolate，V8 就中止。上游的 CI 每個測試一個 process，碰不到。
- 第 1 步整理出來的 24 個 commit，每一個都單獨編過。
- **三個平台都編得過**：`machopo-v16.0.141.32-1` 有三個平台的 release，和 Linux、macOS 的 debug。
- **函式庫的大小**：153 MB（release，沒有壓縮），15.2 的是 217 MB。機器碼差不多（43.1 MB 對 42.9 MB），少的主要是除錯資訊和符號。

### machopo

- **升級才有的問題**，測試抓到、都修了：
  - renderer 的 sandbox 不准 V8 新用到的 `getpriority`、`setpriority`、`arch_prctl`，每個頁面都打不開。要放行的只有這三個：新舊兩份函式庫匯入的 libc 函式比過，V8 直接下的 `syscall()` 也查過（`details.md` 的「介面的變化」）。
  - 收到 structured clone 的 `DOMException` 或 `QuotaExceededError` 時 renderer 被 V8 中止，頁面隨時觸發得了。
  - resizable 的 buffer 讀到空的。
- **每天的 CI 的提醒**，對真的 V8 跑：16.0.141.32 過；16.0.141.22 列出 10 條修正，最舊的 12 天，過；15.2.124.1 列出 45 條，最舊的 148 天，加上 Extended Stable 已經是 160，失敗。
- **WPT**：和 JavaScript 引擎有關的目錄（`html/webappapis`、`webmessaging`、`workers`、`webidl`、`streams`、`WebCryptoAPI`、`IndexedDB`……），打開 sandbox 之後再加上 `fetch`、`FileAPI`、`xhr`、`encoding`、`compression`、`url`、`media-source`、`beacon`、`html/canvas`，一共 5,024 個測試，沒有退步。
- **DevTools 的回答和 Chrome 160 比**（`test.py cdp`）：V8 inspector 的 case 沒有新的差異。
- **mutation test**：第 2 步 11 個、第 4 步 10 個、第 5 步 36 個、Windows 的 H.264 6 個，最後都抓到。第 5 步第一輪漏了四個，補了測試：字串最後一個字多讀到後面的、空位拿少了、同一種長度的空位沒有先看、系統沒有記憶體時拿過的位址沒有還回來。

### V8 的 sandbox

- **隨機攻擊**（`attack/`）：約 4,600 個 seed，每個一個新的瀏覽器，**越界 0 次**。大部分在 V8 裡無害地當掉。分開數過的 3,880 個裡，128 個是我們自己的檢查擋下來的（拿到的型別不對就 panic，renderer 結束），70 個在時限內沒有結束，沒有往下查：停住的只有那個 renderer。只改我們這邊會讀的東西時 V8 活得比較久，每個 seed 走約 180 步。
- **V8 自己的 sandbox 測試**（197 個，放進 machopo 的頁面跑）：**越界 0 次**。71 個跑完、93 個無害地當掉；33 個要 `d8` 才有的東西（同步收 worker 的訊息、`Realm`、wasm 直譯器），沒有跑完整。
- **字串**：fork 舊的寫法，另一個 thread 一直改字元時 0.01 秒就失敗。
- **配置器的測試在滿載下重複跑**：約 800 次，沒有失敗。

### 三個平台

都連結下載的 `machopo-v16.0.141.32-1`：

| | Linux | Windows 11 | macOS |
| --- | --- | --- | --- |
| `cargo test --workspace` | 10,738 項過，1 項失敗（不穩定的測試，見最後一節；那一套重跑三次都過），13 項略過 | 10,723 項過，0 失敗，12 項略過 | 10,689 項過，0 失敗，14 項略過 |
| debug 的 V8，`bindings` 和 `dom_js` | 1,252 項過 | 沒有 debug 的 V8 | 1,249 項過，1 項略過 |
| 平常的網站 | | 15 個 | 8 個 |

- **接到 `main` 的 `185d9cde` 後面之後**，Linux 上再跑了整個 workspace（上面的那一欄）；clippy、`cargo fmt --check`、八個 `sanity.py`、`protocol_overview.py --check`、`ci.py patches --check`、`ci.py v8 --check` 和 CI 跑的其他腳本都過。Windows 和 macOS 的是接上去之前跑的，那 5 個 commit 沒有再跑。
- **macOS 要另外連結兩樣東西**，不然 `bindings` 和 `dom_js` 的測試編不出來（`details.md` 的「macOS 上的連結」）。用到其中一樣的 `toHex` 在有 SME2 的 M4 上試過：`perf` 的 `machopo` 的 renderer 裡，19 種長度（0 到 1,000,003）、3 種起點，結果都對，`fromHex` 轉得回來。
- **Windows 上找到一個 RFC 0274 留下的問題**，和 V8 無關：畫面全部是壞的 H.264，Linux 的解碼器說出錯，Media Foundation 什麼都不說，網頁於是以為播得了。改成送完了、一張都沒有解出來過，就是檔案壞了；中間壞幾包照舊跳過去。
- **`unified_heap_marking` 的 `a_chain_of_wrappers_through_incremental_markings`** 在 debug 的 V8 上失敗過，都是測試自己的假設：3,000 個節點不一定夠長到標記中途還在加，改成一直加到標記結束；等第二次標記只等 200 輪，在 M4 上中位數就要 193 輪（111 次有 3 次不夠），改成 2,000 輪，之後 99 次都過。
- **merge 之後的 GC 測試**（CI，2026-12-28，`507389a4`）：`matrix` 五組設定都過，包括前一天 15.2 在 `main` 上當掉的那組（`cppheap-pointer-table-inl.h` 的 `DCHECK`）。`fuzz` 兩份都停在沒有設定的那一次，還沒開始 fuzz：`dropping_the_state_finishes_the_marking_that_runs` 等不到標記開始。
  - **原因是測試的假設**：16.0 在 `--stress-incremental-marking` 底下，isolate 一建好就可能開始第一次標記，比登記 DOM 的 heap 早。那次標記不含這個 heap，debug 的 V8 要約 223 輪的垃圾才結束，測試只等 200 輪。這台的 debug V8 上，機器忙時 100 次有 54 次失敗。`dropping_the_registration_finishes_the_marking_that_runs` 也一樣。
  - **改法**：登記之後先做一次完整的 GC，結束那次標記。之後 1,932 次（debug 932、release 1,000）都過；`bindings` 和 `dom_js` 在 4 個 CPU 上同時跑五份，各 1,252 項都過。
  - **平常的執行不受影響**：登記的時候 heap 是空的；標記中建立的參照，V8 當場就標成活的（`TracedHandles::Create` 的 `needs_black_allocation`），那次標記不會收掉。
- **平常的網站**：`perf` 的 `machopo` 開真的視窗，用腳本操作、看截圖，沒有人用手逛過。兩台都沒有當掉、沒有停住的，和 `main` 做一樣的操作，畫面一樣。
  - Windows：維基百科（中、英）、Hacker News、GitHub、rust-lang.org、doc.rust-lang.org、MDN、BBC News、DuckDuckGo、OpenStreetMap、three.js、React、Excalidraw、python.org，載入之後捲動；DuckDuckGo 打字搜尋、上一頁，OpenStreetMap 拖曳和縮放，sql.js（WebAssembly）跑查詢；把 200 個 1 MB 的 buffer 交給 `structuredClone`，壓縮再解開，內容都對。
  - macOS：維基百科、Hacker News、GitHub、MDN、BBC、Rust 的文件、Apple、YouTube，載入、捲動、點一個連結。

### 效能

**Speedometer**（Linux，20 個 suite 的幾何平均，輪流各 3 次）：升級之後和升級之前比 −2.3%，沒有一個確定變慢；打開 sandbox 之後和升級之後比 −0.3%，分不出差別，記憶體的峰值 +2.9%。

**每次呼叫 DOM**（Linux，`bench.py calls`；打開 sandbox 的連同字串改成複製和自己的配置器）：

| 成員 | 指令：15.2 → 16.0 → 打開 sandbox | 週期 |
| --- | ---: | ---: |
| `firstChild` | 164 → 163 → 163 | 91 → 34 → 35 |
| `getAttribute` | 409 → 406 → 412 | 78 → 75 → 78 |
| `setAttribute` | 952 → 947 → 961 | 163 → 162 → 166 |
| `appendChild` | 1834 → 1826 → 1830 | 299 → 297 → 307 |
| `createElement` | 1315 → 1259 → 1251 | 268 → 258 → 265 |
| `addEventListener` | 686 → 680 → 685 | 129 → 128 → 134 |
| `dispatchEvent` | 3623 → 3509 → 3554 | 844 → 784 → 813 |

其他成員也在這個範圍裡。`list[0]` 升級之後多了 23 個指令（459 → 482），在 V8 自己的 `CallIndexedGetter`，週期沒變。`firstChild` 舊版的 91 個週期應該是那一次量測的雜訊。

**配置 `ArrayBuffer`**（Linux，一個 `new Uint8Array(n)` 幾微秒，連同它的 GC；1 個 isolate／8 個 isolate 同時）。16 KB 以上的每個 byte 都寫過，因為有的配置器把清零留到第一次用的時候：

| 大小 | 沒開 sandbox（系統的 `malloc`） | V8 內建的 | PartitionAlloc（Chrome 的） | 自己寫的，原型 | 自己寫的，正式 |
| --- | ---: | ---: | ---: | ---: | ---: |
| 100 bytes | 0.48／1.1 | 0.57／12.6 | 0.58／5.8 | 0.52／1.8 | 0.55／1.7 |
| 1 KB | 0.65／1.5 | 0.64／15.0 | 0.68／6.2 | 0.66／1.9 | 0.65／1.8 |
| 16 KB | 1.4／4.2 | 4.4／34 | 3.5／28 | 1.2／4.1 | 1.1／4.0 |
| 200 KB | 8.5／46 | 42／132 | 47／84 | 9.8／49 | 8.8／44 |
| 4 MB | 211／1314 | 1079／8672 | 735／3044 | 294／1484 | 194／1424 |
| 33 MB | 1539／7553 | 7448／54217 | 5758／19144 | 3577／9880 | 1290／6423 |

前四種是選之前量的，「正式」是寫完之後和系統的 `malloc` 交替再量的。V8 內建的慢在一把 lock（拿著它清零整塊），和一釋放就把 1 MB 以上的空頁還給系統。PartitionAlloc 的設定照 `d8`，和 Chrome 給 `ArrayBuffer` 的一樣沒有 thread cache。

**真的頁面**（`copies.html`，毫秒，中位數；`main` → 打開 sandbox，Windows 和 macOS 上輪流各兩次，寫的是兩次裡慢的）：

| | Linux | Windows | macOS | Linux，V8 內建的配置器 | Linux，Chrome 160 |
| --- | ---: | ---: | ---: | ---: | ---: |
| `getImageData` 1920×1080 | 1.2 → 1.2 | 1.3 → 1.1 | 0.9 → 0.9 | 2.4 | 2.5 |
| `getImageData` 3840×2160 | 4.6 → 5.4 | 8.5 → 7.6 | 4.2 → 3.4 | 11.0 | 9.2 |
| `new ImageData` 3840×2160 | 1.1 → 1.7 | 5.1 → 2.9 | 1.4 → 1.1 | 7.1 | 0.0 |
| `fetch` 1 MB | 0.4 → 0.2 | 0.6 → 0.4 | 0.2 → 0.2 | 0.5 | 0.7 |
| `fetch` 30 MB | 7.2 → 8.0 | 18.3 → 10.7 | 5.0 → 5.5 | 20 | 20 |

300×150 以下的和 1 KB 的 `fetch` 都量不出差別。原本想過讓 `getImageData` 直接寫進 V8 的記憶體，少複製一次；換了配置器之後和 `main` 差不多，不做。

## 碰到、和 V8 無關、還沒改的

`main` 上都一樣：

- **網站**：
  - GitHub 點資料夾不會換頁：少了 `performance.clearResourceTimings`，它的 script 丟出 `TypeError`。macOS 上點檔案的連結、MDN 側邊的連結，8 秒內也沒有換頁，沒有查是不是同一個原因。
  - BBC 上有 renderer 因為 `UnknownLocalRoot` 被 Browser 結束，沒有查原因。
  - GitHub 部分的字是襯線體；Excalidraw 裡拖曳畫不出圖形，沒有查是它還是操作的方式。
- **不穩定的測試**，都在 `browser`：
  - `render_process_host::tests::a_sync_loads_body_comes_by_its_pipe_and_answers_its_wait_once`、`cross_origin_opener_policy::an_error_page_and_a_redirects_step_swap`：它們要一個沒有人聽的埠，做法是開一個再關掉，同時跑的別的測試可能剛好拿到同一個。量過：關掉之後再開 60 個，3,000 輪有 14 輪拿到同一個埠。留著埠不聽（`bind` 而不 `listen`）就不會。
  - `audio_element::what_an_element_plays_is_heard_to_its_end`：同時在編別的東西時失敗過一次，250 毫秒的聲音少聽到約 19 毫秒（測試容許約 10 毫秒）。加上兩倍半的 CPU 負載跑 72 次都過，原因沒有確定。
- **WPT 過時的預期**，11 個：「A subclass instance will be received as its closest transferable superclass」的 4 個變體，現在會過；擋混合內容（RFC 0249）之後變的 6 個（`beacon/headers` 的 4 個 `https` 頁面、`fetch/cross-origin-resource-policy/scheme-restriction`、`fetch/api/redirect/redirect-keepalive`）；`fetch/api/basic/mediasource`，現在會過。
- 沒有 `Content-Type` 的空回應，`Network.responseReceived` 的 `mimeType` 我們是空字串，Chrome 是 `text/plain`。
