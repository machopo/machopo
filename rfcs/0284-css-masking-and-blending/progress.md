# RFC 0284 的進度：`mask` 和混色

開始日期：2026-12-31

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 1. 遮罩，在同一層 | ✅ | 2026-12-31 |
| 2. 遮罩，跨 layer | | |
| 3. 混色，在同一層 | | |
| 4. 混色，跨 layer | | |

## 驗收

| 領域 | 項目 | 怎麼驗證 |
| --- | --- | --- |
| CSS 的值 | 九個 longhand、`mask`、`mask-position` 和 `-webkit-` 的別名：寫法、寫錯的、讀回來；別名收的值不同 | `cargo test -p style_resolver --test it mask_values`，`test.py wpt css/css-masking/parsing` |
| | computed value、不繼承、動畫（位置和大小內插，其他的一次換過去） | `cargo test -p style --test it mask_values`，`test.py wpt css/css-masking/animations` |
| | 有遮罩的元素是 stacking context，也讓 `preserve-3d` 變平；只有 `none` 或 `url(#id)` 時不算 | `cargo test -p computed_style mask`，`cargo test -p computed_style grouping` |
| 圖片 | 用 CORS 抓，和同一個網址的背景分開；圖來之前整個元素看不見，來了不重新排版 | `cargo test -p renderer --lib a_masks_image` |
| | 會動的圖當遮罩時跟著動 | `cargo test -p renderer --lib an_animated_mask` |
| 畫 | 遮罩在元素裡的東西都畫完之後才畫，位置、大小、重複、`mask-origin`、`mask-clip`（含 `no-clip` 和 `text`）照背景的算法 | `cargo test -p paint --test it mask::` |
| | 幾層怎麼疊（`mask-composite` 和別名的十二種）、`none` 的那一層、`luminance` | 同上，`test.py wpt css/css-masking/mask-image` |
| | 圖還沒來、來不了、`backdrop-filter` 加上來不了的圖 | 同上的 `what_a_mask_hides` |
| | 只在被遮的東西那裡套用，不是整個 layer；遮罩變了，被遮的地方重畫 | 同上的 `a_mask_is_played_where`、`a_mask_that_changes` |
| | 遮住的地方照樣點得到；`IntersectionObserver` 的 `isVisible` 是假的 | 情境 `mask`，`cargo test -p paint --test it intersection` |
| | GPU 畫的和 CPU 畫的一樣 | `cargo test -p raster playback` |
| 在視窗裡 | 換顏色的圖示、兩邊淡出、漸層的框、照亮度的遮罩；拿掉再加回來 | `test.py scenarios mask`（看截圖） |

## 做過的檢查

### 第 1 段（2026-12-31，macOS，Apple M4）

Linux 和 Windows 沒有跑過。

| 跑了什麼 | 結果 |
| --- | --- |
| `cargo test --workspace` | 12,200 個通過、13 個略過、沒有失敗 |
| clippy、`cargo fmt --check`、`sanity.py` 的八項 | 全過 |
| `test.py scenarios mask` | 過，截圖看過：圖示、淡出、漸層的框、照亮度的遮罩都對，拿掉和加回來、換顏色也對 |
| `test.py reftest` | 170 個都和預期一樣 |
| 清單裡 20 個相關的 WPT 目錄（4,131 份） | 沒有這份造成的失敗，見下面 |

**WPT**：

| 目錄 | 做之前整份過 | 現在 |
| --- | --- | --- |
| `css-masking/mask-image/` | 18／118 | 79／118 |
| `css-masking/parsing/` 裡 `mask-*` 的 | 沒有量 | 14／18，另外四份缺 `mask-type`（三份）和 `mask-border`（`mask-valid.sub.html` 的一部分） |
| `css-masking/animations/` 裡 `mask-image`、`mask-position` 和不內插的三份 | 都不過 | 都過 |

- 過的都加進清單；`mask-image/` 再用 GPU 畫 tile（`--gpu-raster=any`）跑一次，也都過。
- `mask-image/` 沒過的 39 份，截圖都看過：SVG 的 `<mask>` 和 SVG 裡面的元素（G2）、inline 元素的三份和 `mask-image-6.html`（C6）、`mask-under-border-radius.html`（內容在捲動容器的 layer 裡，第 2 段），和 `mask-image-url-image-hash.html`（圖的網址的 `#ref` 沒有作用，`docs/limitations.md` 有記）。
- `filter-effects/backdrop-filter-backdrop-root-mask.html` 還不過：`backdrop-filter` 的子元素是自己的 layer，遮不到（第 2 段）。
- `paint-timing/fcp-only/mask-image.html` 逾時：只有遮罩圖的元素，Chrome 算進 first contentful paint，machopo 不算。
- `main`（`54dd5d029`）上也不過的，用它的執行檔跑過對照：`filter-effects/drop-shadow-clipped-001.html`、`will-change-blur-filter-under-clip.html` 和 `web-animations/animation-model/animation-types/` 的 `*-per-property-002.html`。沒有動。
- `intersection-observer/nested-cross-origin-iframe.sub.html` 在同時編譯時失敗過一次；單獨跑，這份和 `main` 都是五次都過。

**mutation test**（`mutants-1.toml`，66 條，在另外複製的一份上跑）：第一次抓到 60 條。沒抓到的六條：

- 三條缺測試，補了：被遮的東西轉到背面時，遮罩把底下的頁面一起清掉（`a_mask_of_what_is_turned_away_clears_nothing`）；外面的裁切改了時，遮罩那塊多重畫一次（`a_clip_that_changes_draws_no_mask_again`）；有遮罩的元素是 stacking context。
- 一條測試的情況不夠：好幾層又裁到文字時，圖在兩層 record 裡（`an_animated_mask_plays` 加一種）。
- 一條測試沒有網址，看不出 `url(#id)` 有沒有被換成完整的網址（`a_masks_fragment_is_no_image`）。
- 一條 mutation 本身沒有改到行為，改寫了。

改完六條都抓到。

**接到 `9ea0b46a6`（RFC 0286 進了 `main`）上重跑**（2026-12-31，同一台）：

- `cargo test --workspace` 12,284 個通過、1 個失敗、13 個略過。失敗的是 `ui` 的 `a_language_adds_a_font_of_its_own_if_any`，不是這份造成的：RFC 0286 沒有在 macOS 上跑過，而 macOS 的 `system-ui` 會得到同一個字型兩次，介面的清單去掉了重複，測試拿來比的沒有。沒有動。
- clippy、`cargo fmt --check`、`sanity.py` 的八項、`protocol_overview.py --check` 全過；情境 `mask` 過，`test.py reftest` 170 個都和預期一樣。
- WPT 的 `css-masking`、`compositing`、`filter-effects`、`css-backgrounds`、`css-images`（1,330 份）：失敗的只有上面那兩份 `filter-effects`；`css-images` 有八份 `object-*-png-*` 比預期好，`main` 上就是這樣。
