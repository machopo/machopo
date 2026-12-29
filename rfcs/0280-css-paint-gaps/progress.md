# RFC 0280 的進度：繪圖的小件

<!-- 設計理由寫在 README.md，查證寫在 details.md，目前仍然成立的限制寫在 docs/limitations.md。 -->

開始日期：2026-12-29

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 1a 問 Chrome 不確定的行為（`details.md` 的「Chromium 的行為」） | ✅ | 2026-12-29 |
| 1b 值：`background-clip` 的 `text`、別名、`-webkit-text-stroke` | ✅ | 2026-12-29 |
| 1c 畫：字的遮罩和描邊，快取和 ink | ✅ | 2026-12-29 |
| 2 `conic-gradient()`、`border-image`、`image-rendering` | | |
| 3 `list-style-image`、`content: url()` | | |
| 4 `text-decoration-skip-ink` | | |
| 5 `background-attachment` 的 `fixed` 和 `local` | | |
| 收尾：量 Speedometer，和做之前的 `main`（`8596e495`）比（使用者 2026-12-29 要求；做到一半的各段不量） | | |

## 驗收

| 領域 | 項目 | 怎麼驗證 |
| --- | --- | --- |
| 值 | `background-clip: text`、`-webkit-background-clip`、`background` shorthand 裡的 `text`：解析、computed value、序列化 | `cargo test -p style --test it background`，`cargo test -p style_resolver --test it background_serialization`，`test.py wpt css/css-backgrounds/parsing` |
| | `-webkit-text-stroke` 和它的兩個 longhand：繼承、關鍵字是 em 的幾分之幾、顏色的插值 | `cargo test -p style --test it text_strokes`，`cargo test -p style_resolver --test it text_strokes` |
| | 沒寫顏色的裝飾線照描邊或填色的顏色 | `cargo test -p style --test it decorations` |
| 遮罩 | 裡面有哪些字：區塊、浮動、行內區塊、絕對定位、裝飾線、描邊、marker；行內元素逐行、bidi、行尾的連字號；table 的列和欄；canvas 不裁 | `cargo test -p paint --test it text_clip::`，`test.py wpt css/css-backgrounds/background-clip` |
| | 只留下字的部分，底下原本的東西不變，空的 tile 也是 | `cargo test -p raster a_layer_cut_by_a_mask` |
| 描邊 | 在填色上、在刪除線下，沒有陰影；選取時照 Chrome | `cargo test -p paint --test it stroke` |
| 快取 | 改了裡面的字，外面盒子的背景重畫；沒改就沿用 | `cargo test -p paint --test it text_in_a_box` |
| 平鋪 | 一塊就蓋滿的背景只畫一次，任何一邊蓋不到就照樣平鋪 | `cargo test -p paint --lib background` |
| 動圖 | 裁到字的背景是動圖時照樣播 | `cargo test -p shell --test it animated_images_advance` |
| 視窗 | `about:demo` 的漸層字和空心字，「Change the words」改了字、漸層跟著變 | `python3 scripts/test.py scenarios backgrounds` |

## 做過的檢查

### 第 1 段

2026-12-29，macOS，Apple M4。

**測試**

| 跑了什麼 | 結果 |
| --- | --- |
| `cargo test --workspace` | 10,771 條過，13 條略過，沒有失敗 |
| clippy、`cargo fmt --check`、`sanity.py` 的八項、`protocol_overview.py --check` | 全過 |
| `test.py reftest`（全部 170 份） | 過。`text/t17-text-decorations.html` 改了：它期待填色透明時 `line-through` 還是 `color` 的顏色，Chrome 160 不畫那條線 |
| `test.py scenarios` 的 `backgrounds`、`text-effects` | 過，截圖看過 |

**WPT**

| 目錄 | 結果 |
| --- | --- |
| `css/css-backgrounds`、`css/css-text-decor`、`css/fill-stroke`、`css/css-images` | 沒有退步；清單多了 30 份 |
| `css/css-text`、`css/css-pseudo`、`css/css-transitions`、`css/css-masking`、`css/compositing`、`css/filter-effects`、`css/CSS2/backgrounds`、`css/css-transforms`、`css/css-content` | 沒有這份造成的退步 |

- **`main`（`8596e495`）上本來就不過的 4 份**，畫面的 hash 也相同，沒有動：`css-pseudo/selection-background-painting-order.html`、`css-text/text-indent/text-indent-min-max-content-001.html`、`filter-effects/drop-shadow-clipped-001.html`、`filter-effects/will-change-blur-filter-under-clip.html`。
- **`main` 上就已經過了、`.ini` 還寫失敗的**，也沒有動：`css-images` 的 `object-fit-*-png-00{1,2}c` 和 `object-position-png-00{1,2}c` 共 8 份、`css-content` 的 1 份，`css-text`、`css-pseudo`、`css-transitions` 的 11 項。
- 沒有加進清單的 `clip-text-*`，原因寫在 `include.txt` 的註解裡。

**mutation test**

43 條（`mutants-1.toml`），全部抓到。第一輪沒抓到的 3 條：

- 描邊寬度變了要重新排版：不需要，它只影響畫面和 ink，改成只重做 fragment，這一條拿掉。
- 連字號不在行內元素的盒子裡：補了 `layout` 的測試。
- 遮罩裡的行內區塊：補了兩個重疊的例子。

**效能**

一頁 80 段長文，2x，從頭捲到尾，raster 810 個 tile，每個 tile 平均花的時間（`perf` profile）：

| 頁面 | 平鋪改之前 | 平鋪改之後 |
| --- | --- | --- |
| 一般的字 | 0.44 ms | 0.45 ms（`main` 0.45 ms） |
| `<body>` 有一般的漸層背景 | 5.14 ms（`main`） | 0.58 ms |
| 整個 `<body>` 是漸層字 | 5.30 ms | 0.78 ms |
| 每段各自是漸層字 | 1.16 ms | 0.70 ms |
| 每段都是空心字 | 1.16 ms | 1.13 ms |

- 沒有用到這些功能的頁面沒有變慢。
- 漸層字慢在每個 tile 多兩層 layer；整個 `<body>` 的還要走過整份錄下來的字，才知道哪些在 tile 裡。最壞的情況是一般頁面的 1.7 倍，不用為它替 `DrawRecord` 另外做索引。
- 空心字慢在外框線：Vello 不快取描邊的字形，每個 tile 都重新展開。
