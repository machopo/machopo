# RFC 0275 的進度：V8 升到 16.0，打開它的 sandbox，之後跟著修正走

開始日期：2026-12-27

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 1. 兩個 fork 搬到 16.0（Linux） | ✅ | 2026-12-27 |
| 2. machopo 用上它（Linux），第一次量 Speedometer | ✅ | 2026-12-27 |
| 3. 三個平台都編得過（fork 的 CI 試編） | | |
| 4. 每天的 CI 提醒 V8 舊了 | ✅ | 2026-12-27 |
| 5. 打開 V8 的 sandbox，第二次量 Speedometer；release，Windows 和 macOS 一次測完，merge 回 `main` | | |

## 驗收

| 項目 | 怎麼驗證 |
| --- | --- |
| V8 是 16.0 分支上最新的修正 | `bindings` 印出的 V8 版本，和 V8 的 repo 的 `branch-heads/16.0` 比 |
| `CVE-2026-85046` 修好了 | V8 的 `regress-crbug-542403045.js` |
| V8 內部的位置變了就編不過 | 改錯一個常數，V8 的 fork 或 `rusty_v8` 編不過 |
| V8 落後時每天的 CI 說得出來 | `ci.py` 的檢查和它的測試 |
| V8 的 heap 被改壞時碰不到外面 | `--sandbox-testing` 的回歸測試和我們自己的 |
| 各自快慢多少 | `bench.py speedometer --against`，數字在 RFC 0012 的 `progress.md` |

## 做過的檢查

### 第 1 步（2026-12-27，Linux）

`rusty_v8` 的 fork：上游 `v158.1.0` 加 24 個 commit，每個只做一件事；V8 的 fork：Chromium 的 `01ea1430edb`（16.0.141.32）加 4 個。兩個都還只在本機。

- **fork 自己的測試**，release：22 個測試檔和文件裡的範例都過（`test_api` 339 項過，2 項標成 `#[ignore]`）。debug（V8 的 `DCHECK` 全開）：也都過，但 `test_api` 要把 `isolate_drop_order` 分開跑。它是應該 panic 的測試，會留下一個沒釋放的 isolate；之後同一個 process 做 snapshot，V8 的 debug 檢查發現 snapshot 和還活著的 isolate 用的不同，就中止。上游的 CI 用 nextest，每個測試一個 process，所以碰不到。
- **每個 commit 單獨檢查**：24 個都用 `cargo check` 編過 Rust、用 clang 檢查過 `binding.cc` 的語法。前三個有上游本來就有的一個警告，第四個 commit 修掉。最後一個 commit 的內容和跑過測試的檔案完全一樣。
- **V8 內部的位置**：`static_assert` 在 release 和 debug 都編過；bindgen 用 V8 帶的 libclang 和 Fedora 的 libclang，產生的 `src_binding.rs` 一樣。
- **函式庫的大小**：153 MB（release，沒有壓縮），15.2 的是 217 MB。機器碼差不多（43.1 MB，原本 42.9 MB）；少的主要是除錯資訊和符號。
- **`machopo/make_crate_test.py`**：9 項過。
- **還沒有做的**：在 Windows 和 macOS 上編（第 3 步）；`machopo-release.yml` 的改動要等 push 才跑得到。

### 第 2 步（2026-12-27，Linux）

machopo 連結本機編的 V8 16.0（`RUSTY_V8_ARCHIVE`）。`Cargo.toml` 和 `Cargo.lock` 要等第 5 步的 release 才換，在那之前這條 branch 只能這樣編。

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

還沒做的：Windows 和 macOS（第 5 步，最後一次測完）。

碰到、和 V8 無關、還沒改的：

- `browser` 的 `render_process_host::tests::a_sync_loads_body_comes_by_its_pipe_and_answers_its_wait_once` 不穩定：它要一個沒有人聽的埠，做法是開一個再關掉，同時跑的別的測試可能剛好拿到同一個。之後單獨跑 8 次都過。
- WPT 的「A subclass instance will be received as its closest transferable superclass」4 個變體，預期是 `PRECONDITION_FAILED`，實際上過了；舊的 V8 也過，是預期過時。
- 沒有 `Content-Type` 的空回應，`Network.responseReceived` 的 `mimeType` 我們是空字串，Chrome 是 `text/plain`；Chrome 152 和舊的 machopo 也是這樣。

### 第 4 步（2026-12-27）

`ci.py v8 --check`，每天的 CI 的 `v8-release` 跑它。和 `angle --check` 共用同一段程式和期限（31 天），ANGLE 的那一份改成也用它。趁第 3 步等 fork 的 CI 時做的。

- **對真的 V8 跑**：說連結的是 16.0.141.32 時過；16.0.141.22 時列出 10 條修正，最舊的 12 天，過；15.2.124.1（升級前的）時列出 45 條，最舊的 148 天，加上 Extended Stable 已經是 160，失敗。一次 9 到 17 秒。
- **現在的 `Cargo.toml` 跑它會失敗**：釘的 release 叫 `machopo-v152.2.0-37`，看不出是哪一版 V8。第 5 步換到新的 release（`machopo-v16.0.141.32-1` 這樣的名字）之後才過。
- **測試**：`ci_v8_test.py` 5 項、`ci_angle_test.py` 7 項，都過。
- **mutation test**（`mutants-4.toml`）：10 個全部抓到。
