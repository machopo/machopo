# RFC 0167 的進度：box layout 的效能

開始日期：2026-12-07

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 1. scrollable overflow 存在 fragment 上 | ✅ | 2026-12-07 |
| 2. 建 fragment 和釋放盒子 | | |
| 3. `lay_out_box` 的小事 | | |
| 4. SVG 的子樹（開始前單獨確認） | | |
| 5. 巢狀的 flexbox：先量次數，再決定 | | |

## 驗收

| 項目 | 怎麼驗證 |
| --- | --- |
| 文件的大小和 scrollable overflow 從 fragment 上存的範圍來：深層的盒子、行（在它的盒子裡的位置上）、沒有面積的盒子、裁切、layout containment、fixed、反向的軸 | `cargo test -p layout --test it block:: contain:: position::` |
| fragment 沿用時範圍跟著盒子移動，深處長大時一路往上反映 | `cargo test -p layout --test it update::a_kept_fragments_reach_moves_with_its_box` |
| debug build 的交叉檢查：容許捨入、抓得到漏掉的盒子 | `cargo test -p layout --lib reach_tests` |

## 做過的檢查

### 開始前的基準（2026-12-07）

Linux x86_64（Fedora 45），machopo `907ec860`，Chrome for Testing 152.0.7977.82；`bench.py speedometer`（各 10 個 iteration）：20 個 suite 合計 machopo 767.9 ms、Chrome 665.9 ms。這份每一段會量的五個 suite：

| Suite | machopo | Chrome | 比值 |
| --- | ---: | ---: | ---: |
| NewsSite-Next | 67.2 | 63.5 | 1.06 |
| NewsSite-Nuxt | 56.5 | 49.9 | 1.13 |
| React-Stockcharts-SVG | 75.0 | 59.7 | 1.26 |
| TodoMVC-Svelte-Complex-DOM | 14.3 | 10.0 | 1.42 |
| Perf-Dashboard | 47.1 | 44.8 | 1.05 |

同一天兩邊照種類取樣（`--sample --iterations 5`、`--sample --browser chrome --iterations 5`）：box layout 一類 machopo 72.0、Chrome 56.8 ms；照 suite 和函式分的數字在 `README.md` 的「現在的時間在哪」。

### 第 1 段：scrollable overflow 存在 fragment 上（2026-12-07）

Linux x86_64（Fedora 45）。

**新的測試**：`layout` 的 `block::document_size_covers_overflow_from_deep_boxes`（穿過兩層盒子的盒子、在 padding 裡的行、沒有面積的盒子裡的盒子、沒有面積也沒有內容的盒子、只在一個軸上有長度的盒子、layout containment）、`block::scrollable_overflow_toward_the_start` 加一例（反向的軸上，item 裡的盒子往上伸出去）、`update::a_kept_fragments_reach_moves_with_its_box`（上面的盒子變高，沿用的 fragment 的範圍跟著往下；深處的盒子變大，文件跟著變大；途中的盒子改成裁切，就不到了）、單元測試 `reach_tests`（200 層、位移加起來不是整數的樹：存的值和從根走的差在捨入，交叉檢查不 panic；漏了一個子節點的範圍會 panic）。

**mutation test**（`mutants-1.toml`，20 條，在 `systemd-run --user --scope -p MemoryMax=16G -p MemorySwapMax=0` 底下）。`Reach::of_box`、`moved`、`extend_overflow` 的 16 條用 release build 跑 `cargo test --release -p layout --test it`：release 沒有交叉檢查，抓到的都是測試自己抓的（debug build 裡每一條都會先被交叉檢查擋下）。第一次 13 條抓到、3 條沒抓到，各補了測試後重跑都抓到：

- layout containment 不擋內容：原本只有 paint containment 的測試；補了 `contain: layout` 的一例。
- 行算在盒子的原點：原本那一例的行就在原點；改成盒子有 padding、行比盒子高。
- 上緣不搬到子節點的位置：上緣只在反向的軸上看得到，原本的例子都被 in-flow 的 margin box 蓋住；補了 item 裡的盒子往上伸的一例。

抓到的 13 條：fixed 的盒子照樣算、有面積的條件改成兩軸都要或改成永遠成立、裁切的盒子不擋、不算行、不算子節點、子節點的範圍不搬到它的位移、搬的時候左邊用 y、右邊／下緣不搬、「哪裡都不到」改成原點、被問的原點不加、建 fragment 時當作不是 fixed。交叉檢查自己的 4 條（`cargo test -p layout --lib reach_tests`）都抓到：容許值放大一億倍、容許值是 0、走訪不往子節點走、不跑檢查。

沒有弄壞的：SVG 圖片的兩個 fragment 的範圍（`svg_image_fragment`）。它們經過同一個 `Reach::of_box`，現在沒有人問 SVG 圖片的 fragment 伸到哪裡（畫的時候用的是給它的大小）；有人問時 debug build 的交叉檢查會比對。

**跑過的檢查**：`cargo test -p layout -p paint -p renderer`（`layout` 71 個單元測試、517 個整合測試；`paint` 10 和 314；`renderer` 161）、`cargo fmt --check`、`cargo clippy -p layout --all-targets -- -D warnings`、`sanity.py` 七項、`test.py reftest`（168 個，沒有非預期）、`test.py wpt css/css-overflow css/cssom-view css/css-contain css/css-position css/css-scroll-anchoring`（沒有非預期；`cssom-view/scroll-behavior-smooth-navigation.html` 是清單上的 known intermittent）。
