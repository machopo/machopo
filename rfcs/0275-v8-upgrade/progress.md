# RFC 0275 的進度：V8 升到 16.0，打開它的 sandbox，之後跟著修正走

開始日期：2026-12-27

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 1. 兩個 fork 搬到 16.0（Linux） | ✅ | 2026-12-27 |
| 2. machopo 用上它（Linux），第一次量 Speedometer | ✅ | 2026-12-27 |
| 3. 三個平台都編得過（fork 的 CI 試編） | ✅ | 2026-12-27 |
| 4. 每天的 CI 提醒 V8 舊了 | ✅ | 2026-12-27 |
| 5. 打開 V8 的 sandbox，第二次量 Speedometer；release，Windows 和 macOS 一次測完，merge 回 `main` | Linux 上做完、量完，release 發了，接在新的 `main` 後面；Windows 和 macOS 過了（2026-12-28）；還沒 merge 回 `main` | |

## 驗收

| 項目 | 怎麼驗證 |
| --- | --- |
| V8 是 16.0 分支上最新的修正 | `bindings` 印出的 V8 版本，和 V8 的 repo 的 `branch-heads/16.0` 比 |
| `CVE-2026-85046` 修好了 | V8 的 `regress-crbug-542403045.js` |
| V8 內部的位置變了就編不過 | 改錯一個常數，V8 的 fork 或 `rusty_v8` 編不過 |
| V8 落後時每天的 CI 說得出來 | `ci.py` 的檢查和它的測試 |
| V8 的 heap 被改壞時碰不到外面 | `--sandbox-testing` 的回歸測試和我們自己的 |
| 各自快慢多少 | `bench.py speedometer --against`，數字在 RFC 0012 的 `progress.md` |

## Windows 和 macOS 要測的

拉 `0275`，V8 會自己下載，不用設定什麼。修了東西就 commit 在 `0275`；結果填在這裡。

它接在 RFC 0274 的後面，那份的最後一段在這兩台上只查過編得過：第一項順便就跑到了，方便的話把 `../0274-system-decoders/progress.md` 的「沒有試的」裡其他的指令也跑一次。

| 要跑的 | 為什麼 | Windows 11 | macOS |
| --- | --- | --- | --- |
| `cargo test --workspace` | V8 換了版本、開了 sandbox；`renderer_sandbox`、`gpu_sandbox` 和配置器的測試都在裡面 | ✅ 2026-12-28：10,723 項過，0 失敗，12 項略過。第一次有一項失敗，和 V8 無關，修好了（「Windows」） | ✅ 2026-12-28，M4，macOS 26.7.3：10,689 項過，0 失敗，14 項略過；先修了連結（下面的「macOS」） |
| `V8_FORCE_DEBUG=1 CARGO_TARGET_DIR=<絕對路徑，另一個目錄> cargo test -p bindings -p dom_js` | V8 的 `DCHECK` 只在 debug 的 V8 有 | 沒有 debug 的 V8，不用跑 | ✅ 2026-12-28，同一台：1,249 項過，0 失敗，1 項略過；同樣要先修連結 |
| 開視窗用幾個平常的網站 | 三個平台的 V8 是分開編的 | ✅ 2026-12-28：15 個網站，沒有當掉；和 `main` 比過的畫面一樣（「Windows」） | ✅ 2026-12-28，同一台：8 個網站，和 `main` 的一樣；是腳本操作真的視窗、看截圖，還沒有人用手逛過 |
| `perf` 的 `machopo` 開 `rfcs/0275-v8-upgrade/copies.html`，`main` 的和 `0275` 的各兩次，輪流 | 配置器向系統拿、還記憶體的方式每個系統不同，Linux 上和 `main` 差不多（下面的「真的頁面」） | ✅ 2026-12-28：沒有變慢，4K 的和 30 MB 的 `fetch` 比較快（「Windows」） | ✅ 2026-12-28，同一台：4K 的快約兩成，30 MB 的 `fetch` 慢約一成（多 0.5 毫秒），其他差不到 0.2 毫秒（下面的「macOS」） |

## 做過的檢查

### 第 1 步（2026-12-27，Linux）

`rusty_v8` 的 fork：上游 `v158.1.0` 加 24 個 commit，每個只做一件事；V8 的 fork：Chromium 的 `01ea1430edb`（16.0.141.32）加 4 個。

- **fork 自己的測試**，release：22 個測試檔和文件裡的範例都過（`test_api` 339 項過，2 項標成 `#[ignore]`）。debug（V8 的 `DCHECK` 全開）：也都過，但 `test_api` 要把 `isolate_drop_order` 分開跑。它是應該 panic 的測試，會留下一個沒釋放的 isolate；之後同一個 process 做 snapshot，V8 的 debug 檢查發現 snapshot 和還活著的 isolate 用的不同，就中止。上游的 CI 用 nextest，每個測試一個 process，所以碰不到。
- **每個 commit 單獨檢查**：24 個都用 `cargo check` 編過 Rust、用 clang 檢查過 `binding.cc` 的語法。前三個有上游本來就有的一個警告，第四個 commit 修掉。最後一個 commit 的內容和跑過測試的檔案完全一樣。
- **V8 內部的位置**：`static_assert` 在 release 和 debug 都編過；bindgen 用 V8 帶的 libclang 和 Fedora 的 libclang，產生的 `src_binding.rs` 一樣。
- **函式庫的大小**：153 MB（release，沒有壓縮），15.2 的是 217 MB。機器碼差不多（43.1 MB，原本 42.9 MB）；少的主要是除錯資訊和符號。
- **`machopo/make_crate_test.py`**：9 項過。
- **還沒有做的**：在 Windows 和 macOS 上編（第 3 步）；`machopo-release.yml` 的改動要等 push 才跑得到。

### 第 2 步（2026-12-27，Linux）

machopo 連結本機編的 V8 16.0（`RUSTY_V8_ARCHIVE`）。`Cargo.toml` 和 `Cargo.lock` 到第 5 步有了 release 才換，所以這之前的 commit 只能這樣編。

- **漏洞**：V8 的 `regress-crbug-542403045.js` 做成一頁，加上 `--allow-natives-syntax --maglev`：舊的 `machopo`（V8 15.2.124.1）`assertFalse` 失敗，新的全過。
- **測試**：`cargo test --workspace` 10,632 項過、2 項失敗：一項是新寫的 sandbox 測試自己寫錯，改好之後過；另一項不穩定，和 V8 無關（見下面）。debug 的 V8（`DCHECK` 全開）跑 `bindings` 和 `dom_js`，1,231 項全過。
- **測試抓到、升級才有的問題**，都修了：
  - renderer 的 sandbox 不准 V8 新用到的 `getpriority`、`setpriority`、`arch_prctl`，每個頁面都打不開（`details.md` 的「介面的變化」）。要放行的只有這三個：新舊兩份函式庫匯入的 libc 函式比過，多的只有 `__poll_chk`（就是 `poll`）；V8 直接下的 `syscall()` 也查過。
  - 收到 structured clone 的 `DOMException` 或 `QuotaExceededError` 時 renderer 被 V8 中止，頁面隨時觸發得了。
  - resizable 的 buffer 讀到空的。
- **mutation test**（`mutants-2.toml`）：11 個全部抓到。
- **V8 內部的位置變了就編不過**：把 `machopo_layout.h` 寫死的 12 個常數全部改錯，12 個 `static_assert` 都失敗；改回來沒有錯誤。
- **V8 的 flag**：machopo 和 Chrome 160 的預設只差兩項，都是刻意的（`details.md` 的「給 V8 的 flag」）。
- **WPT**：`html/webappapis`、`html/infrastructure/safe-passing-of-structured-data`、`webmessaging`、`workers`、`webidl`、`streams`、`WebCryptoAPI`、`ua-client-hints`、`IndexedDB` 裡清單有的，沒有退步。
- **DevTools 的回答和 Chrome 160 比**（`test.py cdp`）：V8 inspector 的 case（值、屬性、console、context、例外、debugger）沒有新的差異。
- **clippy、`cargo fmt --check`、八個 `sanity.py`、`protocol_overview.py --check`**：過。

**每次呼叫 DOM 的指令數**（`bench.py calls`，`main` 的 `421a2cdb` → 這一步）：

| 成員 | 指令 | 週期 |
| --- | ---: | ---: |
| `firstChild` | 164 → 163 | 91 → 34 |
| `nodeType` | 141 → 137 | 31 → 31 |
| `getAttribute` | 409 → 406 | 78 → 75 |
| `setAttribute` | 952 → 947 | 163 → 162 |
| `appendChild` | 1834 → 1826 | 299 → 297 |
| `createElement` | 1315 → 1259 | 268 → 258 |
| `addEventListener` | 686 → 680 | 129 → 128 |
| `dispatchEvent` | 3623 → 3509 | 844 → 784 |
| `classList (first)` | 2617 → 2606 | 688 → 680 |
| `nextSibling (first)` | 1919 → 1891 | 430 → 420 |
| `list[i] (first)` | 2338 → 2319 | 517 → 494 |
| `list[0]` | 459 → 482 | 92 → 92 |
| `0 in list` | 492 → 496 | 97 → 99 |

`list[0]` 多的在 V8 自己的 `PropertyCallbackArguments::CallIndexedGetter`（取樣：每次 12 → 26 個指令），我們的部分沒有變多，週期也沒變，不改。`firstChild` 舊版的 91 個週期應該是那一次量測的雜訊：同樣的指令數，別的成員沒有這樣的差。

**Speedometer**：和升級之前的 `main` 比，20 個 suite 的幾何平均 −2.3%，沒有一個確定變慢；每個 suite 的數字、記憶體和對 Chrome 160 的比值在 RFC 0012 的 `progress.md`。

還沒做的：Windows 和 macOS（「Windows 和 macOS 要測的」）。

碰到、和 V8 無關、還沒改的：

- `browser` 的 `render_process_host::tests::a_sync_loads_body_comes_by_its_pipe_and_answers_its_wait_once` 不穩定：它要一個沒有人聽的埠，做法是開一個再關掉，同時跑的別的測試可能剛好拿到同一個。之後單獨跑 8 次都過。
- WPT 的「A subclass instance will be received as its closest transferable superclass」4 個變體，預期是 `PRECONDITION_FAILED`，實際上過了；舊的 V8 也過，是預期過時。
- WPT 另外 7 個預期過時的，`main` 上也一樣。擋混合內容（RFC 0249）之後變的 6 個：`beacon/headers` 的 4 個 `https` 頁面向 `http` 送 beacon，現在被擋，等不到結果；`fetch/cross-origin-resource-policy/scheme-restriction` 的 `http` 圖片不通過；`fetch/api/redirect/redirect-keepalive` 的「mixed content redirect」現在會過。剩下一個是 `fetch/api/basic/mediasource`，現在會過。
- 沒有 `Content-Type` 的空回應，`Network.responseReceived` 的 `mimeType` 我們是空字串，Chrome 是 `text/plain`；Chrome 152 和舊的 machopo 也是這樣。

### 第 3 步（2026-12-27）

fork 的 CI 試編一次（`0a99206`，沒有開 sandbox），不發 release：

- 編得過（這個 workflow 只編，不跑測試）：Linux release（47 分）和 debug（62 分）、macOS debug（68 分）、Windows release（103 分）。
- macOS release 沒有編：GitHub 一直沒有給它機器，自己取消了。和 debug 用的是同一份程式和工具，差別只在最佳化，發 release 時再編（使用者同意，2026-12-27）。
- 開了 sandbox 的在第 5 步發 release 時才編，三個平台都編得過，連同這次沒有編到的 macOS release。

### 第 4 步（2026-12-27）

`ci.py v8 --check`，每天的 CI 的 `v8-release` 跑它。和 `angle --check` 共用同一段程式和期限（31 天），ANGLE 的那一份改成也用它。趁第 3 步等 fork 的 CI 時做的。

- **對真的 V8 跑**：說連結的是 16.0.141.32 時過；16.0.141.22 時列出 10 條修正，最舊的 12 天，過；15.2.124.1（升級前的）時列出 45 條，最舊的 148 天，加上 Extended Stable 已經是 160，失敗。一次 9 到 17 秒。
- **釘著舊的 release 時會失敗**：`machopo-v152.2.0-37` 看不出是哪一版 V8。第 5 步換到 `machopo-v16.0.141.32-1` 之後過了。
- **測試**：`ci_v8_test.py` 5 項、`ci_angle_test.py` 7 項，都過。
- **mutation test**（`mutants-4.toml`）：10 個全部抓到。

### 第 5 步（進行中；Linux 上做完了）

除了「換到 release」，都是用本機編的、開了 sandbox 的 V8（release 和 debug）做的；release 是同一份原始碼。

- **`bindings` 和 fork 的 `unsafe` 逐個看過**：假設 V8 的 heap 可能隨時被改掉，還成不成立。要改的有四個（README 的「打開 V8 的 sandbox」），其他的只靠 sandbox 外面的東西。結論寫在 `soundness.md`。
- **四個都有測試**：
  - 字串：另一個 thread 一直把字元改掉、改回來，同時讀出來，結果都是合法的 UTF-8。fork 舊的寫法 0.01 秒就失敗。
  - context 的 slot：把一個 context 的指到另一個、已經釋放的、從來不存在的。
  - wrapper：把它的 handle 改成表裡每一個項目（8192 個），拿到的都是要的型別或沒有；改壞的 wrapper 拿得到的物件，GC 之後還活著，沒有人拿的那個收掉了。
  - scavenge 要清的參照：兩個參照指同一個物件，只清掉問的那一個。
- **fork 自己的測試**：release 443 項、debug 446 項都過。`slots` 的 `clear_all_context_slots` 要分開跑：它做 snapshot，同一個 process 裡同時建的別的 isolate 會當掉，不開 sandbox 也一樣，是上游的（README.machopo.md）。
- **`bindings` 和 `dom_js`**：release 和 debug 的 V8 都過。`unified_heap_marking` 的 `a_chain_of_wrappers_through_incremental_markings` 在 debug 的 V8 上每次都失敗，和 sandbox 無關：它假設 3000 個節點夠長到標記中途還在加，V8 看時間決定何時標完。改成一直加到標記結束，兩種 V8 各 25 次都過。
- **renderer process 的 sandbox**（`shell` 的 `renderer_sandbox`，21 項）：都過，V8 的 sandbox 沒有用到新的系統呼叫。
- **隨機攻擊**（`attack/`，帶 V8 測試用 API 的 machopo）：一共約 4,600 個 seed，每個一個新的瀏覽器，**越界 0 次**。大部分在 V8 裡無害地當掉。分開數過的 3,880 個裡，128 個是我們自己的檢查擋下來的（拿到的型別不對就 panic，renderer 結束），70 個在時限內沒有結束，沒有往下查：停住的只有那個 renderer。只改我們這邊會讀的東西（wrapper 的 handle、字串的長度和字元、buffer 的欄位）時 V8 活得比較久，每個 seed 走約 180 步。
- **V8 自己的 sandbox 測試**（197 個，放進 machopo 的頁面跑）：**越界 0 次**。71 個跑完、93 個無害地當掉；33 個要 `d8` 才有的東西（同步收 worker 的訊息、`Realm`、wasm 直譯器），沒有跑完整。
- **配置器的測試在滿載下重複跑**：約 800 次（`out_of_memory`、`buffer`、`sandbox_allocator` 三組），沒有失敗。
- **mutation test**（`mutants-5.toml`，36 個）：都抓到。第一輪漏了四個，補了測試：
  - 字串最後一個字多讀到後面的字元：直接測複製的那一段，前後放非 ASCII。
  - 新的空位拿少了、同一種長度的空位沒有先看：各加一個檢查。
  - 系統沒有記憶體時，拿過的位址沒有還回來：解除上限之後把每一份都用滿一次。
  - 那個測試原本給固定的 1200 MB，V8 的 thread 的 stack 也算在裡面，CPU 多的機器會不夠；改成照當時用掉的加。

**整個 workspace**：10,655 項都過，0 失敗；clippy 乾淨。

**換到 release**（`machopo-v16.0.141.32-1`，三個平台的 release、Linux 和 macOS 的 debug；接在 `main` 的 `c8058b4b` 後面）：下載的 V8 上，整個 workspace 10,736 項都過，0 失敗，13 項略過；clippy、`cargo fmt --check`、八個 `sanity.py`、`ci.py patches --check`、`ci.py v8 --check` 都過。下載的 debug V8 跑 `bindings` 和 `dom_js`，1,252 項都過。

- `browser` 的 `audio_element::what_an_element_plays_is_heard_to_its_end` 在換之前的一輪失敗過一次：250 毫秒的聲音少聽到約 19 毫秒（測試容許約 10 毫秒），那時同時在編別的東西。之後加上兩倍半的 CPU 負載跑 72 次都過，原因沒有確定；它量的是即時播放的聲音，接上 `main` 之前也出現過一次。

**macOS**（2026-12-28，M4、24 GB，macOS 26.7.3；連結下載的 `machopo-v16.0.141.32-1`）：

- **debug 的 V8 連結不了**，`bindings` 和 `dom_js` 的測試編不出來；release 的函式庫缺同樣的東西。缺兩樣，`main` 的 V8 15.2 都沒有這個問題：
  - `libc++abi`（`___cxa_throw`、`std::runtime_error`……，48 個符號）：Chromium 的 `buildtools` 在 Apple 的平台上改用系統的，不再編進函式庫；GN 記下要連結它，但我們拿到的是靜態的函式庫，`rusty_v8` 的 `build.rs` 沒有跟著說。fork 的 CI 只編函式庫、不連結成執行檔，所以沒有看到。
  - `___arm_tpidr2_save`：V8 用 SME2 做 `Uint8Array.prototype.toHex` 的程式要，在 clang 自己的執行環境（`libclang_rt.osx.a`）裡，rustc 用 `-nodefaultlibs` 連結，不會帶它。
  - 修在 fork 的 `build.rs`（`2896a5514a90`），由它連結這兩個。只改了 Rust 這邊，函式庫沒有變，所以還是同一個 release，只換了精簡 commit（`8aba0a74c61a`）。
- **`cargo test --workspace`**：編一次，之後 `--lib --bins`、`--test '*'`、`--doc` 分成三份同時跑；編出來的 84 個測試執行檔都跑到了。
- **換到新的精簡 commit、接上 Windows 的修改之後**，這兩項再跑一次。debug 的 V8 1,249 項都過。`--workspace` 10,688 項過、1 項失敗：`shell` 的 `automation_pipe::a_signal_ends_machopo_as_closing_it_does`，是跑的方式造成的，不是 machopo：這次從 script 的 `&` 啟動，子程式會忽略 SIGINT，測試正是送它。單獨跑，SIGINT 照預設時 5 次都過，忽略時 5 次都失敗。
- **`unified_heap_marking` 的 `a_chain_of_wrappers_through_incremental_markings` 在 debug 的 V8 上偶爾失敗**（111 次有 3 次），是測試的上限太緊：等第二次標記結束只等 200 輪，在這台上中位數就要 193 輪（量了 98 次，最多 200）。標記每次都有結束。改成 2,000 輪，之後 99 次都過，連同整個 `bindings` 和 `dom_js` 再跑一次。
- **`toHex`**：這台有 SME2。`perf` 的 `machopo` 的 renderer 裡，19 種長度（0 到 1,000,003）、3 種起點，結果都對，`fromHex` 轉得回來。
- **網站**：`perf` 的 `machopo`，真的視窗，每個網站載入、捲動、點一個連結：維基百科、Hacker News、GitHub、MDN、BBC、Rust 的文件、Apple、YouTube。沒有當掉，也沒有停住的。碰到、`main` 上也一樣的：
  - BBC 上有 renderer 因為 `UnknownLocalRoot` 被 Browser 結束。
  - GitHub 的檔案連結和 MDN 側邊的連結，點了 8 秒內沒有換頁。
- **`copies.html`**（毫秒，中位數；`main` 的 `c8058b4b` 和 `0275` 輪流，各兩次，接著電源）：

  | | `main` | `0275` |
  | --- | ---: | ---: |
  | `getImageData` 1920×1080 | 0.9、0.8 | 0.9、0.9 |
  | `new ImageData` 1920×1080 | 0.1、0.2 | 0.3、0.3 |
  | `getImageData` 3840×2160 | 4.2、3.9 | 3.4、3.3 |
  | `new ImageData` 3840×2160 | 1.4、1.3 | 1.1、1.1 |
  | `fetch` 1 MB | 0.2、0.2 | 0.2、0.2 |
  | `fetch` 30 MB | 4.9、5.0 | 5.4、5.5 |

  300×150 的兩個和 1 KB 的 `fetch` 都是 0.0：頁面的時鐘一格是 0.1 毫秒。
- **RFC 0274 的「沒有試的」**：記在那份的 `progress.md`。

**WPT**：第 2 步的目錄加上 `fetch`、`FileAPI`、`xhr`、`encoding`、`compression`、`url`、`media-source`、`beacon`、`html/canvas`，5,024 個測試，沒有退步。和預期不同的 11 個在 `main`（V8 15.2）上也一樣，是預期過時（第 2 步的「碰到、和 V8 無關、還沒改的」）。

**Speedometer**：和沒開 sandbox 的 16.0 比，20 個 suite 的幾何平均 −0.3%，分不出差別；記憶體的峰值 +2.9%。每個 suite 的數字在 RFC 0012 的 `progress.md`。

**每次呼叫 DOM**（`bench.py calls`，沒開 → 開了，連同字串改成複製和自己的配置器）：

| 成員 | 指令 | 週期 |
| --- | ---: | ---: |
| `firstChild` | 163 → 163 | 34 → 35 |
| `getAttribute` | 406 → 412 | 75 → 78 |
| `setAttribute` | 947 → 961 | 162 → 166 |
| `appendChild` | 1826 → 1830 | 297 → 307 |
| `createElement` | 1259 → 1251 | 258 → 265 |
| `addEventListener` | 680 → 685 | 128 → 134 |
| `dispatchEvent` | 3509 → 3554 | 784 → 813 |

其他成員在這個範圍裡，都不到 5%，照使用者的決定接受。做到一半時 `dispatchEvent` 多了 9.5%，指令數沒變，是程式碼搬了位置（front end 空等的從 1,130 變 2,150）；後來又搬回來了。

**配置 `ArrayBuffer`**（2026-12-27，一個 `new Uint8Array(n)` 幾微秒，連同它的 GC；1 個 isolate／8 個 isolate 同時）。16 KB 以上的每個 byte 都寫過，因為有的配置器把清零留到第一次用的時候：

| 大小 | 沒開 sandbox（系統的 `malloc`） | V8 內建的 | PartitionAlloc（Chrome 的） | 自己寫的，原型 | 自己寫的，正式 |
| --- | ---: | ---: | ---: | ---: | ---: |
| 100 bytes | 0.48／1.1 | 0.57／12.6 | 0.58／5.8 | 0.52／1.8 | 0.55／1.7 |
| 1 KB | 0.65／1.5 | 0.64／15.0 | 0.68／6.2 | 0.66／1.9 | 0.65／1.8 |
| 16 KB | 1.4／4.2 | 4.4／34 | 3.5／28 | 1.2／4.1 | 1.1／4.0 |
| 200 KB | 8.5／46 | 42／132 | 47／84 | 9.8／49 | 8.8／44 |
| 4 MB | 211／1314 | 1079／8672 | 735／3044 | 294／1484 | 194／1424 |
| 33 MB | 1539／7553 | 7448／54217 | 5758／19144 | 3577／9880 | 1290／6423 |

前四種是選之前量的，「正式」是寫完之後和系統的 `malloc` 交替再量的。V8 內建的慢在一把 lock（拿著它清零整塊），和一釋放就把 1 MB 以上的空頁還給系統。PartitionAlloc 的設定照 `d8`，和 Chrome 給 `ArrayBuffer` 的一樣沒有 thread cache。

真的頁面（毫秒，中位數）：

| | `main` | V8 內建的配置器 | 自己寫的 | Chrome 160 |
| --- | ---: | ---: | ---: | ---: |
| `getImageData` 1920×1080 | 1.2 | 2.4 | 1.2 | 2.5 |
| `getImageData` 3840×2160 | 4.6 | 11.0 | 5.4 | 9.2 |
| `new ImageData` 3840×2160 | 1.1 | 7.1 | 1.7 | 0.0 |
| `fetch` 1 MB | 0.4 | 0.5 | 0.2 | 0.7 |
| `fetch` 30 MB | 7.2 | 20 | 8.0 | 20 |

300×150 以下的 `getImageData` 和 1 KB 的 `fetch` 都量不出差別。原本想過讓 `getImageData` 直接寫進 V8 的記憶體，少複製一次；換了配置器之後和 `main` 差不多，不做。

### Windows（2026-12-28）

Windows 11（build 26300，32 條 thread，RX 7900 XTX），下載的 V8。

**`cargo test --workspace`**：第一次 10,721 項過、1 項失敗，修好之後 10,723 項都過。`renderer_sandbox`、`gpu_sandbox` 和配置器的都在第一次就過。

- 失敗的是 `media` 的 `player_video::a_file_may_have_pictures_that_are_broken`，和 V8 無關，每次都失敗：RFC 0274 換了 FFmpeg 之後，這是整套測試第一次在 Windows 上跑。畫面全部是壞的 H.264，Linux 的解碼器說出錯，Media Foundation 什麼都不說，網頁於是以為播得了。
- 改法：送完了、一張都沒有解出來過，就是檔案壞了。中間壞幾包照舊跳過去。補了 `nothing_but_broken_packets_is_an_error`；mutation test（`mutants-windows.toml`）6 個全部抓到。

**`copies.html`**（毫秒，每次的中位數；`perf`，`main` 是 `c8058b4b`，輪流各兩次）：

| | `main` | `0275` |
| --- | ---: | ---: |
| `getImageData` 1920×1080 | 1.3、1.3 | 1.1、1.1 |
| `new ImageData` 1920×1080 | 0.5、0.5 | 0.4、0.4 |
| `getImageData` 3840×2160 | 8.5、8.5 | 7.6、6.0 |
| `new ImageData` 3840×2160 | 5.1、5.1 | 2.9、2.1 |
| `fetch` 1 MB | 0.6、0.6 | 0.4、0.4 |
| `fetch` 30 MB | 18.2、18.3 | 10.5、10.7 |

300×150 的和 1 KB 的 `fetch` 都不到 0.1，看不出差別。

**平常的網站**：`perf` 的 `machopo` 開真的視窗，由 CDP 操作，影片由 CPU 解。

- 14 個網站載入之後捲動：維基百科（中、英）、Hacker News、GitHub、rust-lang.org、doc.rust-lang.org、MDN、BBC News、DuckDuckGo、OpenStreetMap、three.js、React、Excalidraw、python.org。
- 接著和 `main` 做一樣的操作，看視窗的畫面：DuckDuckGo 打字搜尋、上一頁、OpenStreetMap 拖曳和縮放、sql.js（WebAssembly）跑查詢；另外在頁面裡把 200 個 1 MB 的 buffer 交給 `structuredClone`，壓縮再解開，內容都對。
- 沒有當掉，log 沒有錯誤，關掉時都自己結束，畫面和 `main` 一樣。
- 碰到、`main` 也一樣、沒有改的：GitHub 點資料夾不會換頁（少了 `performance.clearResourceTimings`，它的 script 丟出 `TypeError`）；GitHub 部分的字是襯線體；Excalidraw 裡拖曳畫不出圖形，沒有查是它還是操作的方式。

**RFC 0274 的「沒有試的」**：

- `test.py media_ffmpeg fuzz --minutes 2`：VP9 約 10.5 萬次、Opus 約 7.1 萬次，都過，留下的輸入用平常的 FFmpeg 再跑也過。Windows 上 FFmpeg 沒有帶 AddressSanitizer，檢查的只有我們這邊。
- 用顯示卡解碼的兩項（`viz` 的 `by_the_gpu`、`shell` 的 `accelerated_video`）還沒有跑。

clippy、`cargo fmt --check`、八個 `sanity.py` 都過。
