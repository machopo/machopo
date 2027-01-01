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
| 2a `scrollbar-width`、`scrollbar-color`、`scrollbar-gutter` | ✅ | 2027-01-01 |
| 2b `::-webkit-scrollbar` | ✅ | 2027-01-01 |
| 3 `overflow-clip-margin` | ✅ | 2027-01-01 |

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
| 三個標準屬性的解析、讀回來、繼承、動畫 | `cargo test -p style --test it`（`computed::scrollbar_properties`、`interpolation::scrollbar_color`）；`cargo test -p style_resolver --test it cssom::scrollbar_properties` |
| 捲軸多粗、什麼顏色、圓角、藏起來的不畫也點不到 | `cargo test -p compositor --lib scrollbar` |
| `::-webkit-scrollbar` 哪些選擇器收、哪些不收 | `cargo test -p style_resolver --test it stylesheet::scrollbar_selectors` |
| 規則換成什麼、哪些元素有、標準的贏、怎麼 cascade、什麼改變時重算、worker 算的一樣 | `cargo test -p style --test it scrollbars` |
| 根元素和 `<body>` 誰說了算 | `cargo test -p computed_style --lib scrollbar` |
| 整頁的捲軸照誰的；只改捲軸、排版沒變時也更新；`<fieldset>` | `cargo test -p renderer --lib scrollbars` |
| `<textarea>` 和多行的 `<select>` 留多寬 | `cargo test -p layout --test it scrollbar` |
| 在視窗裡：五種捲軸、點軌道和點內容、滑鼠在把手上換色、整頁的捲軸拿掉再換成頁面的 | `python3 scripts/test.py scenarios scrollbar-styles` |
| `overflow-clip-margin` 的解析、讀回來、繼承、動畫、UA 的值 | `cargo test -p style_resolver --test it overflow_clip_margin`；`cargo test -p style --test it overflow_clip_margin` |
| 從哪個框量、圓角怎麼往外擴 | `cargo test -p computed_style --lib overflow_clip_margin`；`cargo test -p gfx --lib` |
| 外面的容器捲得到哪裡、畫到哪裡，數字照 Chrome；margin 改了不重排 | `cargo test -p layout --test it`（`block::a_clip_margin`、`ink::a_clip_margin`、`ink::a_replaced`、`update::a_kept_fragments_reach`）；`<fieldset>`：`fieldset::a_fieldset_has_no` |
| 裁在哪裡、圓角、replaced element、`<svg>`、點不點得到、`IntersectionObserver` 的 root | `cargo test -p paint --test it`（`artifact::a_clip_margin`、`artifact::a_replaced_elements_clip`、`artifact::an_svgs_clip`、`hit_test::what_a_clip_margin`、`intersection::an_element_as_the_root`） |
| 在視窗裡：伸出去的部分點得到、捲得到，改 margin 時跟著變，動畫會結束 | `python3 scripts/test.py scenarios clip-margin` |
| WPT | `python3 scripts/test.py wpt css/css-overscroll-behavior/ css/css-scroll-snap/ css/css-scroll-anchoring/ css/cssom-view/`、`css/css-scrollbars/`、`css/css-overflow/`、`html/rendering/` |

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

### 第 2 段

**和 Chrome 159 比**：同一頁放 28 種寫法（27 種 `::-webkit-scrollbar` 和一種 `scrollbar-color`），每種看五個地方的像素：滑鼠在把手上時的把手和軌道、按住時的把手、滑鼠在軌道上時的把手和軌道。27 種的顏色和寬度完全一樣；`scrollbar-color` 的軌道和沒碰到的把手顏色一樣，其他不同：Chrome 這時畫的是自己 15px 的傳統捲軸，滑鼠在把手上或按住時還會把它的顏色調淡。細節的表在 `details.md` 的「`::-webkit-scrollbar` 的細節」。

照原始碼推錯、量了才改的：只寫 `::-webkit-scrollbar:not(:vertical)` 時，推的是會換成頁面的捲軸，Chrome 沒有。

**做的時候發現的**：`<textarea>` 和多行的 `<select>` 不管 `overflow` 是什麼都留了捲軸的寬度，Chrome 在捲不動時不留；`main` 上就有，這一段修好。

**弄壞程式**（`mutants-2.toml`）：71 條，最後都抓到。第一輪（68 條）漏了 10 條，都是測試不夠，補上了；補的時候找到一個真的問題：捲軸的寬度用 `vw` 這類單位時，worker 重算過的元素每次都算成樣式變了，layout 白做一次。原因是捲軸用的單位併進元素自己的 `unit_flags`，而 worker 比較新舊時還不知道捲軸；改成另外放。另外照 Chrome 量到的，把 `:is()` 裡不能用的 pseudo-class 從「整條規則無效」改成忽略。

**WPT**（2027-01-01，Windows）：

| 目錄 | 結果 |
| --- | --- |
| `css/css-scrollbars/`（新加 25 份，共 57 份）、`css/css-overflow/parsing/scrollbar-gutter-*` | 全過的 22 份，和 `scrollbar-color-003`、`scrollbar-width-015`、`-016`（各有一項要捲軸佔空間，標成預期失敗）。沒加的 32 份都要捲軸佔空間，或要把捲軸畫進截圖；WPT 跑的時候不畫捲軸 |
| `html/rendering/widgets/textarea-scrollbar-sizing-001`、`-002` | 各一項從通過變成過不了，標成預期失敗：它假設捲軸在 `<div>` 裡不佔空間時，在 `<textarea>` 也不佔；machopo 的 `<textarea>` 照 Chrome 的寬度。`textarea-scrollbar-width-none` 因此通過 |
| `css/css-overflow/`、`css/css-pseudo/`、`css/css-ui/`、`css/css-nesting/`、`css/selectors/`、`html/rendering/` 的其他 | 和這一段無關的差異照舊（預期結果過時的七份） |

**整段的檢查**（2027-01-01，Windows）：`cargo test --workspace`（12,638 個通過）、clippy、`cargo fmt --check`、`sanity.py` 八項、`protocol_overview.py --check` 都過。情境跑了和捲動、列表框、選取有關的 15 項，都過。macOS 和 Linux 上還沒跑。

### 第 3 段

**和 Chrome 159 比**（同一份頁面在兩邊跑），表在 `details.md` 的「`overflow-clip-margin`」：

- 裁在哪裡和圓角，60 組（`<div>`、`<img>`、`<canvas>`、`<svg>`、`<iframe>`，逐條掃描線看畫到哪裡）：59 組一樣，另一組是整圓，最上和最下那條線左右各差 1px。
- 外面的容器捲得到哪裡，27 組：26 組一樣，另一組是 machopo 沒有的 `content-visibility: auto`。另外 15 組內容整個在裁切線外面的也一樣。
- 點得到的範圍、`IntersectionObserver` 的 root、`<fieldset>`、`<button>`、`<td>`、根元素：範圍都一樣，只有 Chrome 的 `<fieldset>` 左邊多 1px。

比的時候看到兩件 `main` 上就有、和這一段無關的差別，記進 `docs/limitations.md`，沒有修：寬或高是 0 的盒子也算進捲動的範圍，行內元素超出文字的 padding 不算。

**做的時候改掉的**：

- 先推的是「內容和裁切線沒有重疊就不算」，Chrome 是連盒子自己的範圍一起裁，所以整個被裁掉的內容也讓外面捲得到裁切線。
- `<fieldset>` 有 legend 時本來就不理 margin（內容的盒子沒有它），沒有 legend 時會理；照 Chrome 都不理。

**弄壞程式**（`mutants-3.toml`）：56 條，都抓到。第一輪（59 條）漏了 7 條：4 條是測試不夠，補上了（沒有值的宣告、`lh` 單位、沒有大小的圓角矩形、整個被裁掉的內容）；2 條是多餘的程式，刪掉了；1 條改壞的方式沒有改變行為，拿掉。

**WPT**（2027-01-01，Windows）：

| 目錄 | 結果 |
| --- | --- |
| `css/css-overflow/` 的 `overflow-clip-margin-*`（新加 37 份） | 過 34 份。`-018`、`-019`、`-020` 要捲動容器往內縮，Chrome 也沒有做，標成預期失敗 |
| `css/css-overflow/overflow-clip-scroll-size` | 從過不了變成通過 |
| `css/css-overflow/overflow-no-interpolation` | 10 項從過不了變成通過；其他的期望一步換，標成預期失敗（正文的「`overflow-clip-margin`」） |
| `css/css-backgrounds/`、`css-borders/`、`css-contain/`、`css-images/`、`css-masking/`、`css-tables/`、`css-transforms/`、`css-ui/`、`css/filter-effects/`、`html/rendering/`、`html/semantics/embedded-content/`、`intersection-observer/`、`svg/` | 這一段沒有讓哪一份變差。和預期不同的是 `main` 上就有的（過時的預期，和 `filter-effects` 三份、`input-type-button-clip`） |

`css/css-typed-om/` 的那一份沒有加：machopo 沒有 CSS Typed OM。

**整段的檢查**（2027-01-01，Windows）：`cargo test --workspace`（12,652 個通過）、clippy、`cargo fmt --check`、`sanity.py` 八項、`protocol_overview.py --check` 都過。情境跑了和裁切、圓角、圖片、`<svg>`、iframe、捲動有關的 35 項，都過。macOS 和 Linux 上還沒跑。
