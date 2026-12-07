# RFC 0168：V8 builtins 的 PGO

- 開始日期：2026-12-07
- 狀態：❌ 否決：2026-12-07（第 1 段量過，Speedometer 上看不出差別；使用者決定收掉，「已決定的事項」第 6 條。fork 和 machopo 的程式都沒有改）
- 細節：無（還沒有需要分出去的）
- 進度：`progress.md`

## 摘要

machopo 連結的 V8 沒有用任何 profile 編。這份 RFC 只做其中一種：**builtins 的 PGO**，也就是 V8 在產生 builtin（inline cache、字串和 regexp 的 builtin、解譯器的 handler）時照 profile 排基本區塊、決定分支的方向、排 builtin 之間的順序。做法照 Chrome：build 的時候把一份 profile 交給 `mksnapshot`。第一段用 Google 照 V8 版本公開的 profile，套在現在的設定（sandbox 沒開）上，對得上的 builtin 約四分之三。**量到的結果是 Speedometer 上看不出差別（幾何平均 −0.3%，沒有一個 suite 兩邊的範圍分開），這份 RFC 到第一段為止，沒有採用**；數字在 `progress.md`。下面各節是開始時的設計，留著給之後想走同一條路的人。

## 動機

Speedometer 3.1 上 JS 是和 Chrome 差最多的一類：2026-12-07 的取樣，20 個 suite 合計 305 對 246 ms（+60 ms），只有這一類追平時幾何平均會從 1.163 到 1.070。兩邊最花時間的是同一批 JS 函式和 regexp，machopo 各慢 1.2 到 1.5 倍，沒有單一的慢路徑；`docs/performance-gaps.md` 把原因記成 V8 的 build 和給 V8 的設定。

build 上和 Chrome 的差別查到三項：

| | Chrome | machopo |
| --- | --- | --- |
| builtins 的 PGO | 有（`v8_enable_builtins_optimization`，只在 Chromium 的 PGO build 裡預設打開） | 沒有 |
| C++ 的 PGO（Clang 的 profile） | 有（`chrome_pgo_phase = 2`） | 沒有 |
| V8 的 sandbox | 開 | 沒開 |

目標：

- machopo 的 V8 的 builtin 照 profile 產生，量 Speedometer 上 JS 一類少了多少，照量到的決定留不留。
- 建置流程多出來的東西盡量少：不多一個每次 build 都要跑的訓練步驟。

**不在範圍內**：

- V8 的 C++ 的 PGO、machopo 自己的 Rust 的 PGO（「之後的可能」）。
- V8 的 sandbox 本身（`docs/limitations.md` 的「隔離」記著它在哪個平台都沒開）：它是安全性的功能，動到 `bindings` 的 `unsafe` 論證，另外開 RFC。這份只在「profile 從哪裡來」的選項裡提到它。
- 給 V8 的執行期設定（flag、tier-up 的時機、編譯的 thread）。

這份 RFC 不解決 `docs/limitations.md` 裡的限制。

## 設計概要

對寫網頁的人和用 machopo 的人沒有看得到的差別：同樣的 JS，執行得快一點。

對編 V8 的人（`python3 scripts/ci.py v8`，以及 fork 發 prebuilt 的流程）：build 多讀一份 profile 檔，`mksnapshot` 照它產生 builtin。只連結 prebuilt 的人什麼都不用做。

對升級 V8 的人：profile 是照 V8 的版本和 build 設定產生的，升級 V8、或改了會影響 builtin 的 GN 設定之後，要換一份對得上的 profile（對不上的 builtin 會退回沒有 profile 的編法，不會編錯）。

## 詳細設計

### V8 的 build 怎麼用 profile

查 fork 裡的 `v8/BUILD.gn`（V8 15.2.124.1）得到的：

- GN 參數 `v8_builtins_profiling_log_file` 指到 profile 檔時，`mksnapshot` 多帶 `--turbo-profiling-input <檔案>` 和 `--reorder-builtins`。只有 `mksnapshot` 的輸出（`embedded.S`、`snapshot.cc`）會變，V8 的 C++ 不用重編，所以換 profile 之後的重編是幾分鐘，不是整個 V8 的 40 分鐘。
- profile 的內容是每個 builtin 一筆圖的雜湊（`builtin_hash`）、執行次數、每個分支的方向和每個區塊的次數。`mksnapshot` 產生一個 builtin 時比雜湊，不一樣就不套用那一個 builtin 的 profile。
- V8 的 `BUILD.gn` 固定帶 `--abort-on-bad-builtin-profile-data`：有任何一個 builtin 對不上，build 就失敗。換成 `--warn-about-builtin-profile-data` 可以容許部分對不上，但有任何一個對不上時 V8 會把 builtin 的重新排序整個關掉；所以實際做的是先把 profile 裡對不上的 builtin 濾掉（「已決定的事項」第 5 條），V8 不用改。
- 不指定檔案時，V8 只在 `v8_enable_builtins_optimization` 打開、而且 pointer compression、external code space 和 **sandbox 都開**的 x64／arm64 build 上，自己去找 `tools/builtins-pgo/profiles/x64.profile`。x64 的 profile 可以套在 arm64 上；在 Windows 上編的要用另一份（`x64-rl.profile`，編譯器求值的順序不同，圖的雜湊不一樣）。

### Google 的 profile

- V8 每個版本的 profile 放在公開的 bucket（`chromium-v8-builtins-pgo`，`by-version/<版本>/`），不用登入就能下載。fork 的版本 15.2.124.1 有：`x64.profile`、`x64-rl.profile`、`x86.profile`、`x86-rl.profile`，各約 5 MB，905 個 builtin。
- 它是用 Chrome 的設定（sandbox 開）、跑 JetStream 訓練出來的。
- **2026-12-07 試過**：拿本機已經編好的 `mksnapshot`（machopo 現在的設定：pointer compression 開、sandbox 沒開）帶這份 profile 跑一次（警告模式）。905 個 builtin 裡 703 個對得上，202 個對不上。對不上的照 profile 自己記的執行次數算，佔 48.6%，而且是最熱的那幾個：`LoadIC_Megamorphic`（13.7%）、`KeyedLoadIC_Megamorphic`（4.4%）、`LoadICGenericBaseline`、`SubString`、`RegExpPrototypeExec`、`StoreIC_Megamorphic`、`StringEqual`、`RecordWriteSaveFP`。對得上的裡面最熱的是 `StringAdd_NoMapCheck`（10.0%）、`LoadICTrampoline_Megamorphic`、`StrictEqual`、`EnqueueMicrotask`。
  - 這個比例是 JetStream 的，不是 Speedometer 的。
  - 對不上的原因沒有逐個分：大部分應該是 sandbox（讀 external pointer、trusted pointer 的方式不同），一部分可能是 fork 自己的 GN 設定（`v8_enable_javascript_promise_hooks`、`v8_typed_array_max_size_in_heap = 0`…）。所以就算開了 sandbox，也不保證 905 個全對得上。

### profile 從哪裡來：三個選項

| | A：開 sandbox，用 Google 的 | B：不開 sandbox，用 Google 的 | C：不開 sandbox，自己訓練 |
| --- | --- | --- | --- |
| 涵蓋的 builtin | 大部分（fork 的設定造成的例外要編了才知道） | 703／905；最熱的 IC 沒有 | 全部 |
| 訓練的負載 | JetStream（Google 跑的） | JetStream（Google 跑的） | 自己選（Speedometer，最好加 JetStream） |
| 要做的事 | 先做完 V8 的 sandbox（另一份 RFC 的量） | 下載一個檔、一個 GN 參數、fork 一行修改 | 多編一份帶計數的 V8、跑負載、轉成 profile、存起來 |
| 之後要維護的 | 升級 V8 時換下載的版本 | 同左 | 升級 V8、改 GN 設定時重新訓練；Windows 要在 Windows 上另外訓練一份 |
| 和 Chromium | 一樣 | 同一份 profile，只用上一半 | 同一套工具（`v8_enable_builtins_profiling`、`get_hints.py`），profile 自己的 |

- **A 的成本主要是 sandbox**：`dom_js` 有五處把 Rust 的 `Vec` 直接交給 V8 當 `ArrayBuffer` 的 backing store，要改成放在 sandbox 裡；fork 裡 `unwrap` 跳過 instance type 檢查的快路只在沒有 sandbox 時成立（它佔一次 `nodeType` 呼叫的 callback 約 28%），開了要拿掉；`bindings` 的 soundness 論證要重讀；三個平台的 prebuilt 要換。sandbox 自己也有執行期的成本。
- **B 是三個裡最便宜的，也是唯一今天就能量的**：它回答「builtins 的 PGO 在 Speedometer 上到底值多少」的下限。
- **C 多出來的是一個訓練流程和一份要跟著 V8 更新的檔案**。訓練時 renderer 要能把計數寫出來（`--turbo-profiling-output`），renderer 關在作業系統的 sandbox 裡寫不了檔，要用 `--single-process` 或另外開口。

**先做 B 當第一段，量了再決定**（「已決定的事項」第 2 條）。B 的結果有三種走向：

- 看不出差別：builtins 的 PGO 在 Speedometer 上不值得，這份 RFC 到此為止（A、C 剩下的那一半 builtin 雖然比較熱，但 B 量不到的話很難期待它們翻盤；到時把理由和數字記下來）。
- 有差別：留下 B，然後決定剩下的一半要用 C 補，還是等 sandbox 的 RFC 做完自然補上（A）。
- 介於中間：照量到的數字給使用者決定。

### profile 檔放哪裡

V8 的 `.gitignore` 不收 `tools/builtins-pgo/profiles/` 底下的檔案。兩個做法：

- **放進 rusty_v8 的 fork**（V8 的目錄外面，例如 fork 的 `machopo/` 底下），`v8_builtins_profiling_log_file` 指過去。fork 多兩個約 5 MB 的檔（`x64`、`x64-rl`）；build 不需要網路，哪一份 profile 配哪一個 commit 是確定的。
- **build 時下載**（`ci.py v8` 先跑下載）：fork 不變大，但 build 多一個對外的請求，bucket 哪天不在了 build 就少了 profile。

選的是放進 fork（「已決定的事項」第 3 條）。

### 測試

- 這是 build 的設定，不是新的行為：既有的整套測試（`cargo test --workspace`、WPT、情境）用新的 V8 跑過，確認沒有變。
- build 自己確認 profile 有用上：`mksnapshot` 的警告列出對不上的 builtin，數量記在 `progress.md`；之後升級 V8 時這個數字突然變大，就是 profile 該換了。
- 效能：`bench.py speedometer` 兩個 V8 輪流量（兩份 artifact 各放一個目錄，各自一個 target 目錄）。第 1 段的前後比較使用者已經同意（「已決定的事項」第 4 條）；要不要另外取樣看 JS 一類的組成還沒決定（「待決定」）。
- mutation test：沒有新的 Rust 邏輯可以弄壞；`ci.py` 如果多了下載或檢查的程式，那一段照常寫測試和 mutation test。

### 分階段

1. **不開 sandbox，套 Google 的 profile（選項 B）**：fork 加 profile 檔、GN 參數、把 abort 換成 warn；本機重編 V8；跑測試；量 Speedometer。量完決定留不留。
2. **剩下的一半 builtin**：第 1 段有效才做。決定用自己訓練的 profile（選項 C）還是等 sandbox（選項 A）。
3. **其他平台的 prebuilt**：留下來的設定在 macOS（arm64，用 x64 的 profile）和 Windows（`x64-rl`）上重編、發 prebuilt。

## 缺點

- **V8 的 build 多一個輸入**：一份跟著 V8 版本走的 profile。升級 V8 的步驟多一步。
- **fork 多一處和上游不同的地方**（warn 取代 abort），理由是我們的設定和產生 profile 的設定不完全一樣。
- **選項 B 的 profile 是別人的設定、別人的負載訓練的**：對得上的 builtin 的分支方向大致通用，但不是為我們量身訂的。
- **只動 builtin**：JIT 產生的程式、V8 的 C++（runtime、編譯器、GC）不受影響。JS 的 +60 ms 裡有多少在 builtin，還沒有量過（「待決定」）。

## 理由和其他做法

- **為什麼先做 builtins、不做 C++ 的 PGO**：builtins 的 profile 有現成的、換了只要重跑 `mksnapshot`；C++ 的 PGO 要自己建一整套訓練流程（Chrome 的 profile 綁著 chrome 這個 binary 和當天的 revision，約 1 GB、一天更新約四次，拿來套不實際）。先用便宜的那一種確認 PGO 這個方向在我們這裡值多少。
- **不做會怎樣**：JS 一類維持現在的差距；`docs/performance-gaps.md` 的「可以開 RFC 的方向」記的 JS 那一項（不重編 V8 就沒有可以做的）繼續成立。
- **為什麼不直接做 A**：sandbox 是一份不小的工作，而且它自己會讓 JS 和 bindings 變慢一些；把它和 PGO 綁在一起量，分不出哪個帶來什麼。B 可以先單獨回答 PGO 的問題。

## 先例

- **Chromium**：官方 build（`is_official_build`）預設 `chrome_pgo_phase = 2`，C++ 用 Clang 的 profile（訓練的負載是 Speedometer 3、JetStream 3、system_health、MotionMark），V8 的 builtin 用另一份 profile（JetStream 訓練，照 V8 版本放在 bucket，`gclient` 的 hook 下載）。兩套各自獨立。照做的是 builtin 這一套的用法；不照做的是 C++ 那一套（這份不做）。
- **V8 自己的說明**（`BUILD.gn` 的註解）：自己訓練的五個步驟——用 `v8_enable_builtins_profiling` 編、帶 `--turbo-profiling-output` 跑負載、`get_hints.py` 轉成 hint、需要的話 `combine_hints.py` 合併幾個負載、用 `v8_builtins_profiling_log_file` 再編一次。選項 C 就是這五步。
- **RFC 0086**（2026-11-06 否決）：machopo 的 Rust 和 V8 的 C++ 照 Chrome 的 official build 加 PGO，那時把 builtins 的 PGO 列在範圍外（以為一定要開 sandbox）。這份補上的是那一塊：不開 sandbox 也能套一部分，量過沒有效果。
- **rusty_v8（上游）、Deno、Node.js**：就我查到的 GN 設定，都沒有打開 builtins 的 PGO（`v8_enable_builtins_optimization` 只在 `build_with_chromium` 時預設打開）。沒有另外查證它們各自的 build。

## 已決定的事項

2026-12-07：

1. **這份 RFC 只做 builtins 的 PGO。** machopo 自己的 Rust 的 PGO 列入「之後的可能」（使用者決定）。V8 的 C++ 的 PGO 也一併放到之後（從「先做 builtins 的 PGO 就好」理解的）。
2. **第 1 段做選項 B：不開 sandbox，套 Google 的 profile。** 不選 A：要先做完 V8 的 sandbox，而且和 PGO 一起量分不出各自的影響。不先選 C：多一個訓練流程和一份要跟著 V8 重新訓練的檔案，先用幾乎不花成本的 B 確認這個方向值多少。剩下的一半 builtin 怎麼補，第 1 段量完再決定。
3. **profile 檔放進 rusty_v8 的 fork。** 不選 build 時下載：build 會多一個對外的請求，而且哪一份 profile 配哪一個 commit 不是由 repo 決定的。
4. **第 1 段做完量 Speedometer 的前後比較**（使用者同意）。
5. **profile 先過濾，不改 V8**（實作時發現、自己選的，量完一併告訴使用者）：V8 在任何一個 builtin 的 profile 對不上時把重新排序整個關掉，所以不把 abort 換成警告，改成把 profile 裡對不上的 202 個 builtin 的 hash、分支方向和區塊次數拿掉。V8 一行都不用改，排序保留，build 原本「對不上就失敗」的檢查也還在。
6. **這份 RFC 到此為止，第 1 段不留**（使用者決定）。量到的：20 個 suite 合計 760.2 → 755.0 ms，幾何平均 −0.3%，沒有一個 suite 兩邊三輪的範圍是分開的。原因：main thread 的時間在 builtin 的約 60 ms（下限），三分之二在沒拿到 profile 的 inline cache，拿到的只有約 20 ms。不接著做自己訓練的 profile（選項 C）：能動的也只有那約 60 ms，換來一個訓練流程和一份每次升級 V8 都要重新訓練的檔案。沒有任何東西進 fork 或 machopo 的程式。

## 待決定

無。沒有回答的兩個問題留給之後：

- 自己訓練、涵蓋全部 builtin 的 profile 值多少，沒有量（估計是整體 0.5% 到 1% 的量級，是從取樣推的）。
- 開了 sandbox 之後 Google 的 profile 對得上幾個：fork 的 GN 設定可能讓一部分還是對不上。做 sandbox 的時候順便看。

## 之後的可能

- **V8 的 C++ 的 PGO**：照 Chrome 的配方自己訓練（instrumented 的 V8 連進 machopo、跑 Speedometer 和 JetStream、合併 profile、重編）。
- **machopo 自己的 Rust 的 PGO**（`-Cprofile-generate`／`-Cprofile-use`）：Chrome 的 PGO 涵蓋 Blink；沒有 Google 的 PGO 的 Chromium（Fedora 的）比 Chrome for Testing 慢約 1.21 倍，machopo 是 1.16 倍，所以 DOM、paint、layout 幾類可能一起受益。這是從兩個數字推的，沒有量過。每個平台要不要各訓練一份到時再決定。
- **V8 的 sandbox**：另一份 RFC。做完之後 Google 的 profile 可以照 V8 的預設套用（選項 A）。
- **給 V8 的執行期設定**和 Chrome 的差別（tier-up、編譯的 thread、flag）。
