# RFC 0291 的進度：捲軸的樣式和捲動的邊界

<!-- 設計理由寫在 README.md，查證寫在 details.md，目前仍然成立的限制寫在 docs/limitations.md。 -->

開始日期：2027-01-01

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 1a `scroll-margin`、`scroll-padding`、`overscroll-behavior` 的解析和 computed style | ✅ | 2027-01-01 |
| 1b 捲到哪裡：`scroll-margin`、`scroll-padding` | ✅ | 2027-01-01 |
| 1c 傳不傳出去：`overscroll-behavior` | ✅ | 2027-01-01 |
| 1d WPT、情境、`about:demo` | ✅ | 2027-01-01 |
| 2a `scrollbar-width`、`scrollbar-color`、`scrollbar-gutter` | | |
| 2b `::-webkit-scrollbar` | | |
| 3 `overflow-clip-margin` | | |

## 驗收

| 項目 | 怎麼驗證 |
| --- | --- |
| 三樣的解析、computed style、shorthand、邏輯的名字、動畫 | `cargo test -p style --test it`（`computed::scroll_margins`、`logical::`、`interpolation::scroll_margins`）；`cargo test -p style_resolver --test it cssom::scroll_margins` |
| `scroll-padding` 縮、`scroll-margin` 擴多少：上和左先扣、百分比、負的 | `cargo test -p computed_style scroll_insets` |
| `start`、`end`、`center`、`nearest`、`focus()` 停在哪裡，巢狀的容器、行內的目標、iframe，數字照 Chrome | `cargo test -p renderer --lib`（`scroll_padding`、`a_margin_out_of_view`、`each_scroller_shows`、`a_child_frames_root`） |
| 翻頁照縮過的高度，至少 1px | `cargo test -p compositor a_page_is`；`cargo test -p renderer --lib a_page_is` |
| 捲動錨定不挑 `scroll-padding` 底下的 | `cargo test -p layout --test it scroll_anchor::what_is_under` |
| 滾輪和按鍵留不留得住，平滑和當場的都是；child frame 的根元素 | `cargo test -p compositor overscroll_behavior`；`cargo test -p renderer --lib overscroll` |
| 自己捲不動、只會留住的容器在捲動樹裡，不多出 layer，也不變成主執行緒的範圍 | `cargo test -p renderer --lib the_scroll_tree_has`；`cargo test -p paint --test it hit_test::a_container_that_only_keeps` |
| 只改這幾個 property、排版沒變時，捲動那邊也更新 | `cargo test -p renderer --lib a_change_of_overscroll` |
| 頁面捲動過之後，固定在視窗上的捲動區照它看得到的位置收滾輪 | `cargo test -p compositor a_wheel_picks_a_fixed` |
| 在視窗裡：連結停在頁首下面，`contain` 的側邊欄和 iframe 不帶動頁面，`about:demo` 的章節 | `python3 scripts/test.py scenarios scroll-boundaries` |
| WPT | `python3 scripts/test.py wpt css/css-overscroll-behavior/ css/css-scroll-snap/ css/css-scroll-anchoring/ css/cssom-view/` |

## 做過的檢查

### 第 1 段

**和 Chrome 159 比**（同一份頁面在兩邊跑）：`scroll-padding`、`scroll-margin` 的表，滾輪、按鍵和 iframe 的 `overscroll-behavior`，還有固定在視窗上的捲動區（一般、圓角、`opacity`、`transform`、iframe），結果一樣。不一樣的都有說明：

- 斜著滾、滾一次的剩餘、單軸的捲動容器、沒有 legend 的 `<fieldset>`：`details.md` 的「在 Chrome 量的」。
- iframe 裡的目標有 `scroll-margin` 時，外面的頁面停的位置差一個 margin（1015 和 1000）：照 Chromium 現在的原始碼做，Chrome 159 還是舊的。

**情境找到的問題**：頁面捲動過之後，在固定於視窗的捲動區上滾，捲到的是頁面。`main` 上就有，這一段修好（正文的「`overscroll-behavior`」）。

**弄壞程式**（`mutants-1.toml`）：49 條，最後都抓到。第一輪漏了 8 條，都是測試不夠，補上了：

- `chain` 和 `auto` 一樣、只寫一個值時兩個方向都是它、兩個方向各留各的。
- 捲動容器自己的 `scroll-padding` 底下也不挑錨點；child frame 翻頁照它的根元素縮過的高度。
- 只會留住捲動的容器被蓋到時是主執行緒的範圍；使用者捲得動、沒有 layer 的 `contain` 容器也是。
- 頁面自己的 `overscroll-behavior` 留得住按鍵，不給外面的頁面。

**WPT**（2027-01-01，Windows）：

| 目錄 | 結果 |
| --- | --- |
| `css/css-overscroll-behavior/`、`css/css-scroll-snap/parsing/` 的 `scroll-margin`、`scroll-padding`（新加進清單） | 三份過不了，預期裡寫了原因：`-logical` 要直排（`writing-mode`），`-single-axis`、`-single-axis-keyboard` 要單軸的捲動容器 |
| `css/css-scroll-anchoring/`、`css/cssom-view/` | 四份從過不了變成通過：`scroll-padding-affects-anchoring`、`scrollIntoView-scrollMargin`、`scrollIntoView-scrollPadding`、`scrollIntoView-scrolling-container` |
| `dom/events/scrolling/`、`css/cssom/`、`css/css-cascade/`、`css/css-logical/`、`intersection-observer/`、`uievents/` | 沒有變 |

**整段的檢查**（2027-01-01，Windows）：`cargo test --workspace`（12,603 個通過）、clippy、`cargo fmt --check`、`sanity.py` 八項都過。情境跑了和捲動、iframe、焦點有關的 31 項，都過。macOS 和 Linux 上還沒跑。
