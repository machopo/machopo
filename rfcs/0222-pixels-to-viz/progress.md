# RFC 0222 的進度：給 Viz 的像素

<!-- 怎麼更新見 docs/README.md 的「完成一步時」和「一份 RFC 做完時」。設計理由寫在 README.md，目前仍然成立的限制寫在 docs/limitations.md。 -->

- 開始日期：2026-12-16
- 驗證平台：Linux（Fedora 45，Ryzen AI 9 HX 370，24 核、62 GiB）

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 0 `bench.py ipc` 加 canvas 的 case，量今天的 machopo 和 Chrome | ✅ | 2026-12-16 |
| 1a canvas 一律畫進 tile：拿掉 `canvas_layer`、`TextureLayer`、`create_from`；canvas 相關的 reftest 和 WPT | | |
| 1b tile 拿不到 region 時等；`CreateSharedImage` 的像素跨 process 只能是 region、最多一塊 tile；送的結果不丟 | | |
| 1c headless 的 process renderer 給 shared image；拿掉帶在 frame 裡的像素 | | |
| 2a 預算一個 process 一份（renderer 和 Viz） | | |
| 2b Viz 拒絕：超過 process 的上限是壞訊息；合計滿了、GPU 配不出來時 context lost | | |
| 2c `CompositorFrame` 的手寫 `impl MaxWireLen`，`viz.rs` 的 `legacy_unbounded` 到 0 | | |
| 2d 量和驗收、收尾 | | |

## 驗收

| 項目 | 怎麼驗證 |
| --- | --- |

## 做過的檢查

每一步一段：日期和平台；新的測試；mutation test（弄壞了什麼、哪個測試失敗、沒抓到的和原因）；視窗裡的手動確認；找到的 bug；不穩定的測試；跑過的檢查和測試數字。

### 0：`bench.py ipc` 的兩個 canvas case（2026-12-16，Linux）

- **新的 case**（`scripts/bench/ipc/ipc.py`）：
  - `canvases-shown-small`：8 個 2,048² 的 canvas 顯示成 32 px；
  - `canvas-one-to-one`：一個 1,200×900 的 canvas，1:1 蓋滿視窗；
  - 每個畫面把每個 canvas 畫成一個隨機色相的漸層，每次 30 個畫面，量 ms／畫面。
  - 頁面在第一次計時前多送一個標記。工具在收到標記時和收到結果時，各讀一次整棵 process 樹的 CPU（Linux 的 `/proc`），報告多一列「CPU ms」／畫面。
  - 頁面自己檢查：每個畫面都在前一個之後；最後（不計時）讀回中間的一點，不能是透明或全黑。
- **工具的改動**（`scripts/bench/common.py`）：
  - `run_in_machopo` 和 `run_in_chrome` 多一個 `marked` 參數。
  - `take_marked`：第一個送來的是標記才讀 CPU。頁面在標記之前就失敗時，送來的直接當成結果，不會等到逾時。
  - 錯誤訊息和以前一樣。
- **量測工具自己的測試**（`python3 scripts/bench/ipc/ipc_test.py`，27 個，都通過，含 Chrome）：
  - 頁面和大小；只有 canvas 的 case 有標記；頁面送的標記和工具認的一樣。
  - 每畫面 CPU 的算法。兩邊的 run 都照 case 帶不帶標記，畫面數是 `ITERATIONS × FRAMES`。
  - `/proc` 的讀法：名字裡有空白和括號的、不在樹底下的、stat 被截短的；也讀這個 process 自己的。
  - 報告的 CPU 列：有一次 run 沒讀到時沒有這一列。
  - machopo（renderer 是 process 和 thread 兩種）和 Chrome 跑兩個 case，都量到 CPU。
  - canvas 沒畫、頁面在標記之前就失敗、畫面沒有往前，各自是錯誤。
- **不穩定的測試，找到原因並修好**：
  - 第一次跑 mutation test 時，「原本的程式」那一輪的 `test_each_case_in_machopo` 失敗。連跑 20 次失敗 5 次，每次都是 CPU 量到 0。
  - 原因：測試的 canvas case 原本每次只有 3 個畫面，計時的 6 個大約 100 ms；`/proc` 的 CPU 以 1/100 秒為單位。小 canvas 每個畫面最少用 1.5 ms CPU（兩邊各量 8 次），6 個畫面約 9 ms，可能被算成 0。
  - 不是少算了 process：renderer 是 Browser 的子 process，CDP 列出的兩個 process 都在樹裡。
  - 改成每次 30 個畫面（計時的 60 個，CPU 最少約 90 ms）之後，連跑 20 次都通過。
- **mutation test**（`test.py mutate`，22 個，全部抓到）：
  - 頁面的測試抓到：harness 沒有放標記的地方；沒有 case 有標記；每個 case 都有標記；標記放在暖機之前。
  - `ResultTests` 抓到：CPU 用秒；沒有畫面數；只除以一次 iteration 的畫面；Chrome 一律有標記；machopo 不帶標記。
  - `ReportTests` 抓到：有 run 沒讀到 CPU 也出 CPU 列；CPU ms 當成越多越好。
  - `CpuTests` 抓到：`/proc` 的 stat 從第一個 `)` 讀；只算 user time；只算根 process；截短的 stat 照讀；沒有除以 tick。
  - 真的跑瀏覽器的測試抓到：
    - 第一個送來的一律當成標記（頁面在標記之前失敗時要等到逾時，62 秒才失敗）；
    - 收到結果時沒讀 CPU；
    - Chrome 和 machopo 的 runner 不收標記。
  - canvas 的錯誤測試抓到：不檢查讀回的 canvas；不檢查畫面有沒有往前。
  - 沒有放進去的：每個畫面的時間是一次 iteration 除以 `FRAMES`，測試只看有沒有數值，守不住這個除法。這次 1:1 量到 16.7 ms，和 60 Hz 對得上。
- **其他工具的測試**（`common.py` 的 runner 它們也用）：
  - `blink_perf_test.py`：46 個，1 個跳過（只在 Windows 跑的）；`census_test.py`：5 個。都通過。
  - `speedometer_test.py`：150 個，1 個失敗。這是 RFC 0205、0211 記過的：探測頁預期 machopo 沒有 CSS nesting，但 RFC 0163 已經加了。和這份無關。
- `sanity.py docs` 通過。
- **基準**（`python3 scripts/bench.py ipc --cases canvases-shown-small,canvas-one-to-one`，3 次輪流）：
  - 版本：machopo `b5e06ec7`（perf），Chrome for Testing 152.0.7977.82。
  - CPU 每次 run 只有一個值，3 個值算不出區間，只寫中位數。
  - 和寫 RFC 時用另一支腳本量的一致（`details.md` 的「canvas 當 layer 和畫進 tile（第 1 條）」的「今天」那一欄）：`small8` 21.9 fps（45.7 ms）、67.7 CPU ms；`viewport` 4.8 CPU ms。
  - 第 2d 段驗收時，用 `--against` 和這一段的 commit 在同一台機器上輪流跑，不直接比這裡的數字。

  | Case | 單位 | machopo | Chrome | machopo ÷ Chrome |
  | --- | --- | --- | --- | --- |
  | `canvases-shown-small` | ms／畫面 | 45.2（45.1–45.2） | 28.1（28.0–28.1） | 1.61 |
  | `canvases-shown-small` | CPU ms／畫面 | 67.1 | 29.2 | 2.30 |
  | `canvas-one-to-one` | ms／畫面 | 16.7（16.7–16.7） | 16.7（16.7–16.7） | 1.00 |
  | `canvas-one-to-one` | CPU ms／畫面 | 4.67 | 3.87 | 1.21 |
