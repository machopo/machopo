# RFC 0168 的進度：V8 builtins 的 PGO

開始日期：2026-12-07

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 1. 不開 sandbox，套 Google 的 profile | 量過，不採用 | 2026-12-07 |
| 2. 剩下的一半 builtin | 不做 | |
| 3. 其他平台的 prebuilt | 不做 | |

## 驗收

| 項目 | 怎麼驗證 |
| --- | --- |
| builtin 照 profile 產生 | `mksnapshot` 的警告列出對不上的 builtin，數量記在下面 |
| 行為沒有變 | `cargo test --workspace` 連結新的 V8 |
| JS 一類變快 | `bench.py speedometer` 兩個 V8 輪流量 |

## 做過的檢查

### 開始前（2026-12-07，Linux x86_64）

拿本機已經編好的 `mksnapshot`（pointer compression 開、sandbox 沒開）帶 Google 的 `x64.profile`（V8 15.2.124.1）在警告模式跑一次：905 個 builtin 裡 703 個對得上，202 個對不上；對不上的照 profile 記的執行次數算佔 48.6%（JetStream 的比例）。

### 第 1 段：量測（2026-12-07，Linux x86_64，AMD Ryzen AI 9 HX 370）

做法和原本寫的不同的一處：V8 只要有一個 builtin 的 profile 對不上，就把 builtin 的重新排序整個關掉（`BuiltinsCallGraph::set_all_hash_matched(false)`）。所以沒有把 `--abort-on-bad-builtin-profile-data` 換成警告，改成先把 profile 裡對不上的 202 個 builtin 的 hash、分支方向和區塊次數濾掉（54,816 行；每個 builtin 的執行次數留著），V8 一行都不用改，排序也保留。過濾過的 profile 在 V8 原本「對不上就失敗」的設定下編得過。

- **build**：profile 用 `GN_ARGS` 的 `v8_builtins_profiling_log_file` 交給 build，fork 沒有任何修改。只重跑 `mksnapshot`，10 秒。帶 profile 的 binary 裡 builtin 的排列不同（最前面是 `LoadICTrampoline_Megamorphic`、`LoadIC_Megamorphic`、`Add_Generic_Baseline`、`StringAdd_NoMapCheck`）。
- **Speedometer 3.1**（同一個 commit 編兩個 machopo，只差連結的 V8；兩個輪流各 3 輪，每輪 10 個 iteration）：20 個 suite 的中位數合計 760.2 → 755.0 ms（-5.2 ms），幾何平均 0.997（−0.3%）。11 個 suite 變快、8 個變慢，各 suite 在 −2.5% 到 +2.5% 之間，**沒有一個 suite 兩邊三輪的範圍是分開的**：看不出差別。
- **為什麼這麼小**（拿 2026-12-07 整份 box layout 做完時的取樣算，只算得到每個 suite 列出來的前幾十個函式，所以是下限）：
  - renderer main thread 的樣本裡，自己的時間在 builtin 的至少 7.8%（20 個 suite 合計約 60 ms）。
  - 其中三分之二在這次對不上、沒有拿到 profile 的 builtin：`LoadICGenericBaseline`（1.6%）、`KeyedLoadIC_Megamorphic`（1.0%）、`LoadIC_Megamorphic`（0.6%）、`KeyedStoreIC_Megamorphic`、`KeyedLoadIC`、`StoreIC`。拿到 profile 的只佔樣本的約 2.6%（約 20 ms），最多的是 `CallFunction_*` 和 `BaselineOutOfLinePrologue`。
  - 所以這一段能動的時間本來就只有約 20 ms，量到的合計 −5.2 ms（幾何平均 −0.3%）和雜訊分不開：其中 2.7 ms 是 TodoMVC-jQuery 一個 suite 的，它三輪的範圍是 102.4–109.4 對 106.1–110.7。

### 收尾（2026-12-07）

使用者決定這份 RFC 到此為止。量測用的東西都還原了：V8 的 build 目錄重新照沒有 profile 的設定編過（`mksnapshot` 的指令裡沒有 `--turbo-profiling-input`），`../third_party/rusty_v8_artifacts` 的 archive 和量測前的 sha256 相同；兩份暫時的 artifact 和兩個 target 目錄刪掉了。rusty_v8 的 fork 沒有修改，machopo 只有這份 RFC 的文件。過濾 profile 的做法：拿 `mksnapshot` 帶 `--warn-about-builtin-profile-data` 跑一次列出的 builtin，把 profile 裡它們的 `builtin_hash`、`block_hint`、`block`、`block_count` 各行拿掉，`builtin_count` 留著。

### 收尾之後：JS 照 tier 分（2026-12-07，使用者要求）

machopo、Fedora 的 Chromium 158 和 Chrome for Testing 152 各取樣一次（20 個 suite 各 5 個 iteration），結果和做法在 `docs/performance-gaps.md` 的「JS 拆開：和同一版 V8 的 Chrome 直接比」。和這份 RFC 有關的兩點：

- 「待決定」原本的問題「JS 的時間有多少在 builtin 裡」：machopo 的 JS 一類約 305 ms 裡，builtin 約 134 ms、V8 的 C++ 約 104 ms、JIT 的程式約 68 ms（第 1 段量完時從舊樣本估的「builtin 至少 60 ms」是只看每個 suite 前幾十個函式的下限）。
- JS 直接呼叫的 builtin 和它再往下一兩層的，直接比樣本數是 machopo 4063 對 Chrome for Testing 4006 個（多 1.4%；換成 ms 是 168.4 對 157.6，取樣讓兩邊變慢的幅度不同）：Chrome 的 builtin（有完整的 builtins PGO 和 sandbox）只比 machopo 少 2 到 11 ms。這和第 1 段量不出差別一致，自己訓練 profile（選項 C）的上限也就是這個量級。
