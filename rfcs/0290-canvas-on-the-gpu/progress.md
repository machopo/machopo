# RFC 0290 的進度：用 GPU 畫 2D 的 canvas

<!-- 設計理由寫在 README.md，支撐決定的查證和量測寫在 details.md，目前仍然成立的限制寫在 docs/limitations.md。 -->

開始日期：2027-01-01

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 0 原型（不合併） | ✅ | 2027-01-01 |
| 1 頁面裡的畫布 | | |
| 2 來源：圖片、另一個畫布、影片、WebGL | | |
| 3 worker 的 `OffscreenCanvas` | | |
| 4 記憶體和三個平台 | | |

## 驗收

| 項目 | 怎麼驗證 |
| --- | --- |

## 做過的檢查

### 第 0 段：原型

2027-01-01，Linux（Ryzen AI 9 HX 370、Radeon 890M，Fedora 45，RADV）。程式在本機的 branch `0290-prototype`，Vello 的 fork 在本機的 branch `canvas-blend`，都沒有 push，也不合併。用環境變數 `MACHOPO_GPU_CANVAS=<最小的面積>` 打開，沒設時和現在一樣。

量到的數字在 `details.md` 的「原型量到的」。對照「已決定的事項」第 4 條：

| 標準 | 結果 |
| --- | --- |
| CPU 時間的中位數是現在的 1/2 以下 | 0.20（2560×1452） |
| 最差的那一種不比現在慢 | `lighter`，0.45 |
| 3840×2178 上六種都有 60 fps | 都有 |
| 改到的上游原有的程式 300 行以內 | 多 238 行、少 77 行，不含測試；兩個加起來是 315 行 |

**原型沒做的**，都是第 1 段之後要做的：

- 讀回用 GPU 的畫布：`getImageData()`、`toDataURL()` 和當成別的畫布的來源時是空的；`putImageData()` 沒有效果。
- GPU process 換掉、shader 還沒編好、兩邊搬來搬去。
- worker 的畫布。
- 一格裡畫非常多筆時，不會先送一部分。
- 新的行為還沒有自己的測試，也沒跑 mutation test。
- fork 的內建混色在底不是透明時不對（`details.md` 的「原型量到的」最後）。

**跑過的測試**：machopo 的 `raster`、`compositor`、`compositor_paint`、`viz`、`protocol`、`renderer` 都過；`browser`、`shell`、reftest 和 WPT 沒有跑。fork 的 `vello_common`、`vello_cpu`、`vello_gpu`、`glifo` 都過；`vello_tests` 在 lavapipe 上，直接畫和拆成兩半畫各 7,180 個，都過；在 Radeon 上有四個濾鏡的測試不過，沒改的 `cf63c046` 也一樣。fork 給瀏覽器用的 WebGL 那一版沒有編過。
