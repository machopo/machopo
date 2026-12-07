# RFC 0167 的進度：box layout 的效能

開始日期：2026-12-07。
完成日期：2026-12-07（Linux x86_64，Fedora 45；`rust-toolchain.toml` 釘的 toolchain）。

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 1. scrollable overflow 存在 fragment 上 | ✅（留） | 2026-12-07 |
| 2. 建 fragment 和釋放盒子 | ✅（留） | 2026-12-07 |
| 3. `lay_out_box` 的小事 | 不採用（程式還原，測試留著） | 2026-12-07 |
| 4. SVG 的子樹 | 不採用（做完量過，程式還原；做過的那一版是 `f6af2a4f`） | 2026-12-07 |
| 5. 巢狀的 flexbox | 不採用（做過一版，沒有 commit） | 2026-12-07 |
| 6. layout 之後只查捲動過的容器（收尾時加的） | ✅（留） | 2026-12-07 |

## 驗收

| 項目 | 怎麼驗證 |
| --- | --- |
| 文件的大小和 scrollable overflow 從 fragment 上存的範圍來：深層的盒子、行（在它的盒子裡的位置上）、沒有面積的盒子、裁切、layout containment、fixed、反向的軸 | `cargo test -p layout --test it block:: contain:: position::` |
| fragment 沿用時範圍跟著盒子移動，深處長大時一路往上反映 | `cargo test -p layout --test it update::a_kept_fragments_reach_moves_with_its_box` |
| debug build 的交叉檢查：容許捨入、抓得到漏掉的盒子 | `cargo test -p layout --lib reach_tests` |
| fragment 的子節點的順序和 out-of-flow 盒子的位置：float 在 in-flow 之後且不算進位置、直接在 table 裡的 column 沒有 fragment、每個 out-of-flow 盒子的 parent 都拿到它的新 fragment | `cargo test -p layout --test it update::each_out_of_flow_boxs_parent_has_its_new_fragment update::an_out_of_flow_box_after_a_float_is_before_the_in_flow_children tables::columns_give_widths` |
| range 的 thumb 在它的值的位置上，只沿著 track 移動 | `cargo test -p layout --test it form_controls::a_ranges_thumb_is_at_its_value_along_the_track`；`cargo test -p paint --test it theme::` |
| layout 之後每個有 offset 的捲動容器 clamp 到它自己的盒子現在能捲的範圍（深處的、容器裡的容器、out-of-flow 的）；不再是捲動容器或沒有盒子的丟掉 offset、不發 `scroll` 事件 | `cargo test -p renderer scroll::` |

## 做過的檢查

照做的順序，一段一節。mutation test 的 spec（`mutants-1.toml` 到 `mutants-4.toml`、`mutants-6.toml`）在 git 的歷史裡，結果記在各節。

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

**量測**（Linux x86_64，`perf` profile；這一步 `e8a427ec` 對前一個 commit `64aff8f5`，兩個版本輪流各 3 輪）。

Speedometer 的五個 suite（`bench.py speedometer --suites … --against 64aff8f5`，每輪 10 個 iteration；中位數和區間，ms）：

| Suite | 之前 | 之後 | 變化 |
| --- | --- | --- | ---: |
| NewsSite-Next | 67.7 (66.7–68.9) | 65.0 (63.2–66.0) | −4.0% |
| NewsSite-Nuxt | 56.4 (56.0–57.9) | 54.6 (53.8–56.4) | −3.0% |
| TodoMVC-Svelte-Complex-DOM | 14.0 (13.7–14.4) | 14.1 (13.8–14.5) | +0.7% |
| React-Stockcharts-SVG | 75.3 (73.7–76.3) | 76.0 (74.0–79.0) | +0.9% |
| Perf-Dashboard | 46.8 (46.5–48.0) | 47.7 (46.9–48.9) | +1.9% |

NewsSite 兩個 suite 少了 2.7 和 1.8 ms，取樣裡 `extend_overflow` 在這兩個是 2.3 和 2.5 ms。其餘三個的區間重疊；Perf-Dashboard 的 +1.9% 沒有另外查（它三輪是 47.4、47.6、48.8），整份做完重新取樣時看。

blink-perf `layout/` 挑的十頁（這份 RFC 每一段都量這十頁；`bench.py blink-perf --against 64aff8f5 --pages …`）：

| 頁 | 單位 | 之前 | 之後 | 變化 |
| --- | --- | --- | --- | ---: |
| `subtree-layout-scrollable-area.html` | ms | 27.4 | 27.6 | +0.5% |
| `flexbox-nested-rows-and-columns-auto-overflow.html` | runs/s | 17186.5 | 16544.9 | −3.7% |
| `nested-tables-with-overflow-auto.html` | runs/s | 10184.3 | 10161.4 | −0.2% |
| `many-block-children-fixed-inline-size.html` | runs/s | 2249.3 | 2235.8 | −0.6% |
| `chapter-reflow-once.html` | runs/s | 1072.1 | 1079.5 | +0.7% |
| `flexbox-row-nowrap.html` | runs/s | 6778.8 | 6840.9 | +0.9% |
| `flexbox-deeply-nested-column-flow.html` | runs/s | 96902.4 | 97716.1 | +0.8% |
| `flexbox-lots-of-data.html` | runs/s | 723.1 | 726.8 | +0.5% |
| `many-block-children-rebuild-box-tree.html` | runs/s | 1123.5 | 1123.3 | −0.0% |
| `subtree-detaching.html` | ms | 83.6 | 83.6 | −0.1% |

這些頁每次只改一小塊，原本的走法在裁切的盒子就停，所以沒有什麼可省；持平是預期的。**慢了的一頁**（`flexbox-nested-rows-and-columns-auto-overflow.html`，25 層每層都裁切的 flexbox，三輪都一致）：兩個版本各取樣一次（`perf record`，16141 對 15543 runs/s，重現）。照函式比每次 run 的時間：`scrollable_overflow` 加 `extend_overflow` 0.50 → 0.08 µs，`BoxTree::fragment` 3.53 → 3.41 µs；多出來的在這一步沒有改到的函式：taffy 的 `compute_flexbox_layout` 13.7 → 15.0 µs、`BoxTree::compute_box` 5.0 → 5.8 µs、`lay_out_box` 8.8 → 9.5 µs。這三個函式佔的指令數比例兩邊一樣（26.7% 對 26.8%、8.76% 對 8.80%、13.8% 對 14.3%），變的是每個指令花的 cycle。看起來是 build 的程式碼排列不同造成的，不是多做了事；沒有進一步證實（要換一種排列再編一次），之後各段量這一頁時看它會不會自己回來。

### 第 2 段：建 fragment 和釋放盒子（2026-12-07）

Linux x86_64（Fedora 45）。

**開始前從取樣看到的**（開始前的那一次取樣，20 個 suite 合計）：`BoxTree::release` 連同它底下的是 5.1 ms：自己 1.9、搬 `LayoutBox`（memmove）0.9、解構舊的盒子 0.8、`forget_texts` 0.6、把 layout view 的樣式轉成 taffy 的 0.45、`mi_free` 0.4；全部來自 `update_document`。`BoxTree::fragment` 自己 5.2 ms，照 inline 進去的函式分：拿沿用的子 fragment 的計數 27%、樣式的計數 15%、三個暫時的陣列 22%、`out_of_flow_places` 6%、放掉舊的 fragment 8%。

**新的測試**：`update::each_out_of_flow_boxs_parent_has_its_new_fragment`（兩個 out-of-flow 盒子各有自己的 parent，containing block 變高、parent 沒有重排：兩個 parent 都拿到新的 fragment）、`update::an_out_of_flow_box_after_a_float_is_before_the_in_flow_children`（inline 內容裡 float 之後的 out-of-flow 盒子，位置不把 float 算進去）、`tables::columns_give_widths` 加一例（`display: table-column` 直接放在 table 裡、沒有 column group：照樣給寬度、沒有 fragment；HTML 的 `<col>` parser 會包進 `<colgroup>`，原本的例子走不到這裡）。

**mutation test**（`mutants-2.toml`，10 條，`cargo test -p layout -p paint`，同樣的記憶體限制）：第一次 7 條抓到、3 條沒抓到，都是改寫前就沒有測試守的行為，各補了上面的一個測試後重跑都抓到：out-of-flow 的位置對著整個陣列算（float 也算進去）、table 的 column 有 fragment（另外確認過整個條件拿掉會被抓到）、只先做第一個 out-of-flow 盒子的 fragment。抓到的 7 條：float 也排進 in-flow、沒有 float、out-of-flow 盒子不排進子節點、位置都算在最前面、out-of-flow 的子節點留在原地、out-of-flow 盒子的 fragment 不先做、釋放的盒子留在位子上。`LayoutBox::vacant` 的內容沒有弄壞：它和原本填的空盒子只差 taffy 的樣式和樣式指標，沒有人讀空位子的這兩樣。

**跑過的檢查**：`cargo test -p layout -p paint -p renderer`（`layout` 71 和 519；`paint` 10 和 314；`renderer` 161）、`cargo fmt --check`、`cargo clippy -p layout --all-targets -- -D warnings`、`sanity.py` 七項、`test.py reftest`（168 個）、`test.py wpt css/css-position css/css-tables css/css-flexbox css/css-lists css/css-overflow`（1154 個測試，沒有非預期）。

**量測**（這一步 `f4c94f95` 對第 1 段 `26504860`，兩個版本輪流各 3 輪）。

Speedometer 的五個 suite（中位數和區間，ms）：

| Suite | 之前 | 之後 | 變化 |
| --- | --- | --- | ---: |
| NewsSite-Next | 64.4 (63.0–65.3) | 64.6 (63.0–66.4) | +0.3% |
| NewsSite-Nuxt | 54.9 (53.4–57.7) | 53.3 (52.7–54.5) | −2.9% |
| TodoMVC-Svelte-Complex-DOM | 14.1 (13.9–14.4) | 14.4 (14.0–14.6) | +1.8% |
| React-Stockcharts-SVG | 74.2 (73.4–75.4) | 74.1 (73.1–76.0) | −0.1% |
| Perf-Dashboard | 47.6 (46.6–48.1) | 47.5 (46.8–47.8) | −0.2% |

五個的幾何平均 −0.2%：這一步在這幾個 suite 上的效益（取樣估約 0.3 到 0.6 ms 一個）比它們的雜訊小，分不出來。Perf-Dashboard 在第 1 段的 +1.9% 這次是 47.6 對 47.5，沒有再出現。

blink-perf `layout/` 的十頁：

| 頁 | 單位 | 之前 | 之後 | 變化 |
| --- | --- | --- | --- | ---: |
| `subtree-layout-scrollable-area.html` | ms | 27.5 | 27.8 | +1.1% |
| `flexbox-nested-rows-and-columns-auto-overflow.html` | runs/s | 16540.7 | 17208.5 | +4.0% |
| `nested-tables-with-overflow-auto.html` | runs/s | 10236.6 | 10725.8 | +4.8% |
| `many-block-children-fixed-inline-size.html` | runs/s | 2231.5 | 2253.5 | +1.0% |
| `chapter-reflow-once.html` | runs/s | 1079.0 | 1080.7 | +0.2% |
| `flexbox-row-nowrap.html` | runs/s | 6853.9 | 6888.7 | +0.5% |
| `flexbox-deeply-nested-column-flow.html` | runs/s | 98600.6 | 98924.5 | +0.3% |
| `flexbox-lots-of-data.html` | runs/s | 735.3 | 721.3 | −1.9% |
| `many-block-children-rebuild-box-tree.html` | runs/s | 1103.0 | 1165.3 | +5.6% |
| `subtree-detaching.html` | ms | 83.8 | 71.5 | −14.7% |

十頁時間的幾何平均 −2.9%。釋放盒子的兩頁（`subtree-detaching`、`many-block-children-rebuild-box-tree`）快了 15% 和 5.6%。第 1 段慢了 3.7% 的那一頁（`flexbox-nested-rows-and-columns-auto-overflow`）回到 17208 runs/s，和第 1 段之前的 17186 一樣：這一步沒有改它走的路，所以那次是 build 的程式碼排列（工具的報告自己也寫：同樣的程式的兩個 build 在一頁上可以差到三分之一，看幾何平均）。`flexbox-lots-of-data` 的 −1.9% 照同樣的理由不當成變慢，下一段再看。

### 第 3 段：`lay_out_box` 的小事（2026-12-07）

Linux x86_64（Fedora 45）。做了 slider 的 thumb；照 `order` 排子節點不做（理由在 `README.md` 的第 3 段）。這一版後來還原了（下面的「第 3 段還原」）。

**新的測試**：`form_controls::a_ranges_thumb_is_at_its_value_along_the_track`（thumb 的位置直接從 fragment 讀：值 25 和 75 的在 track 的四分之一和四分之三、垂直方向不動；原本只有 `paint` 的測試從畫出來的那一段的寬度間接看水平位置）。

**mutation test**（`mutants-3.toml`，5 條，`cargo test -p layout -p paint`）：4 條抓到（比例不乘、track 的空間不扣尾端的內距、thumb 不算尾端的 margin、不放 thumb）；「垂直方向也照水平的量移動」第一次沒抓到（原本就沒有測試看 thumb 的垂直位置），補了上面的測試後抓到。

**找到的**：`writing-mode: vertical-lr` 的 range，thumb 還是沿水平方向移動（寫測試時看到：值 25 的 thumb 在 (28.25, 0)）。這一段沒有改到這個行為，改寫前後一樣；沒有再查是 control 的大小沒有跟著轉，還是 track 的書寫方向沒有傳下去。

**跑過的檢查**：`cargo test -p layout -p paint -p renderer`（`layout` 71 和 520；`paint` 10 和 314；`renderer` 161）、`cargo fmt --check`、`cargo clippy -p layout --all-targets -- -D warnings`、`sanity.py` 七項、`test.py reftest`（168 個）、`test.py wpt html/rendering css/css-flexbox css/css-ui`（565 個測試，8725 個檢查）：2 個非預期，都是預期 FAIL 而 PASS 的 subtest，在 `html/rendering/widgets/shadow-dom.html`（`<select multiple>` 和 `<select size=4>` 有帶 slot 的 shadow tree）。是 DOM 的行為，這份 RFC 沒有改到 `dom`；沒有在純 `main` 上重跑確認，預期檔沒有動。

**量測**（這一步 `f756735f`對第 2 段 `8a91c811`，兩個版本輪流各 3 輪）。Speedometer 的五個 suite（中位數，ms）：NewsSite-Next 65.1 → 65.5（+0.5%）、NewsSite-Nuxt 53.7 → 53.6（−0.2%）、TodoMVC-Svelte-Complex-DOM 14.2 → 14.0（−1.8%）、React-Stockcharts-SVG 74.2 → 75.8（+2.2%，區間 73.3–76.0 對 73.7–77.2）、Perf-Dashboard 47.3 → 47.1（−0.4%）；幾何平均 +0.1%。blink-perf 的十頁時間的幾何平均 −0.4%：`many-block-children-fixed-inline-size` +2.3% runs/s（子節點很多的盒子，不再複製子節點的清單），`flexbox-lots-of-data` +1.2%（第 2 段的 −1.9% 回來了），其餘在 ±0.7% 以內。這一步在取樣裡約 0.75 ms、分散在 20 個 suite，Speedometer 上分不出來是預期的；Stockcharts 的 +2.2% 沒有另外查（這一步只動到有 slider 的盒子走的路，區間重疊）。

### 第 4、5 段開始前的量測（2026-12-07）

都是暫時加在程式裡的計數（`eprintln!`），用 `bench.py speedometer --suites … --browser machopo --iterations 2` 跑、從 `machopo.log` 讀，量完還原，沒有 commit。

**SVG（React-Stockcharts-SVG）**：`collect_again` 重抓 `<svg>` 時把新舊兩棵 `SvgSource` 照位置比對。兩個 iteration 共 52 次重抓、30852 個節點次；整棵子樹和上一次相等的節點 20546 個（67%）；不相等但同一個 DOM 節點的 9650 個，其中種類和樣式也相同的 1486 個。照步驟：平移的 20 次每次是 723 個節點、721 個相同；縮放的 32 次是 450 到 720 個節點、170 到 210 個相同。

**巢狀的 flexbox（NewsSite-Next）**：`lay_out_box` 進來時照盒子記下輸入，`layout()` 結束時彙總。兩個 iteration 共 323 次排版：76294 次呼叫、13841 個盒子次；flex 容器 8410 個次、54121 次呼叫，其中 `PerformLayout` 7198 次；輸入完全相同的重複 0 次。一個 flex 容器在一次排版裡被呼叫的次數（次數：容器數）：1：349、2：740、3：571、4：1770、5：1156、6：300、7：890、8：180、9：174、10：511、12：1424、13：345。照外面有幾層 flex 容器（層數：容器數、呼叫數、平均）：0：314、317、1.0；1：352、720、2.1；2：478、1158、2.4；3：665、3305、5.0；4：685、3382、4.9；5：831、4601、5.5；6：1058、5284、5.0；7：2642、24683、9.3；8：617、5226、8.5；9：168、645、3.8；10：300、1800、6.0；11：300、3000、10.0。把「只量大小、高度未知」的呼叫的可用高度當成一樣之後，不同的輸入是 55339 個（全部的盒子），flex 容器少 14867 次。

**上限**（`compute_box` 裡把這一類的可用高度一律換成 max-content，不是對的規則；對 `8513173b`，兩個版本輪流各 3 輪）：NewsSite-Next 65.0 (63.9–66.4) → 60.3 (59.8–62.8)，−7.2%；NewsSite-Nuxt 53.7 (53.0–54.7) → 50.5 (49.6–52.5)，−6.0%。

**粗略的規則錯在哪**：同一個改動（不判斷盒子、一律換）跑 `cargo test -p layout`（520 個整合測試、71 個單元測試）和 `test.py wpt css/css-flexbox css/css-sizing css/css-align`（394 個測試、6534 個檢查）：全部和原本一樣，沒有一個失敗或非預期的結果。兩件事：正確的規則能做到的離上限不遠；現有的測試守不住「大小看可用高度」的情況（taffy 裡看得到的：row flexbox 把定值的可用高度當成 stretch 的 item 的高、item 的寬又跟著高變，例如有比例的圖；column 而且換行的 flexbox；grid 的 track），做這一段時要先補這些測試。

### 第 5 段：巢狀的 flexbox（2026-12-07，不採用）

Linux x86_64（Fedora 45）。做過的一版和不採用的理由在 `README.md` 的第 5 段；程式沒有 commit，下面是它留下的數字和找到的事。

**規則放行多少**（暫時的計數，NewsSite-Next 和 NewsSite-Nuxt 各兩個 iteration 合計，量完還原）：flex 容器的呼叫是只量高度 28210 次、只量寬度 20650 次（另有 3434 次帶著已知的高度）、真的排版 14444 次：每次排版被量約 3.6 次，原本約 6.5 次。可以換（只量大小、高度未知、可用高度不是全部）而沒換、也沒中快取的約 2.1 萬次：column 的 flexbox 量高度約 6.9 千次、column 裡有 replaced 的 item 或 item 自己跟著的約 6.9 千次、row 的 item 的高度跟著的約 5.2 千次。

**量到的**（都對 `8513173b`，兩個版本輪流各 3 輪；規則是實驗版，最後一版沒有再量）：只換量寬度的呼叫的上限（不判斷盒子）NewsSite-Next 65.9 → 62.9（−4.4%）、NewsSite-Nuxt 54.4 → 52.0（−4.2%）；實驗版的規則 64.5 → 63.0（−2.2%）和 53.9 → 51.7（−4.1%）。

**找到的**：

- taffy 的 flexbox 在定值的可用高度下量一個高度不定的 flex 容器，有三個尺寸和 Chrome 不同（Chrome 152 用同樣的頁面量過，`.o` 是 `display: flex; height: 100px; align-items: flex-start`，容器是它的 item）：row 的容器裡被 stretch 的 `<canvas>` 是 200×100（Chrome 300×150：item 用自己的大小）；column 的容器裡 `height: 100px; flex-basis: 0` 的 item 和一行字，容器高 20（Chrome 40：內容的高度），item 換成同樣樣式的 `<canvas>` 時容器是 200×20（Chrome 200×120）；`max-height: 50px` 而換行的 column 裝三行 20px 的字是 40×50（Chrome 兩欄、高 40）。都是這一段之前就有的行為，這一段沒有改：記在 `docs/limitations.md` 的 flex 那一條。
- 行內內容的盒子只量寬度、高度未知的結果不進 taffy 的快取（量出來高度是 0，taffy 不快取 margin 會穿過去的盒子的量測）：兩個 suite 各兩個 iteration 有 3696 次這樣的重複（另有 1454 次是量高度的）。每次便宜（內容的寬度是留著的），記在 `README.md` 的「之後的可能」。
- debug build 的交叉檢查第一版抓不到「透過子節點才跟著」的錯：檢查時底下的盒子也照樣換掉可用高度，而且從快取拿的不比。改成檢查時整棵子樹都不換之後，把規則整個關掉（一律換）會在三個測試的頁面上觸發。
- **那一版的檢查**：`cargo test -p layout`（71 個單元測試、526 個整合測試）、clippy、`sanity.py numerics` 通過；規則的前一版跑過 `test.py wpt css/css-flexbox css/css-sizing css/css-align css/css-grid css/css-writing-modes css/css-tables css/css-position css/css-contain css/css-overflow css/CSS2 html/rendering`（3777 個測試、23473 個檢查），只有第 3 段記過的那 2 個非預期通過，交叉檢查沒有觸發。mutation test 31 條抓到 30 條；沒抓到的是「真的排版時也換掉可用高度」（測試裡有十幾次這樣的呼叫，結果都相同）。交叉檢查原本把動到的 taffy 快取放回去，mutation test 顯示拿掉也沒有測試看得出來，所以拿掉了。

### 第 3 段還原（2026-12-07）

`place_slider_thumbs` 還原成第 2 段的樣子（「已決定的事項」第 7 條），`form_controls::a_ranges_thumb_is_at_its_value_along_the_track` 留著。`mutants-3.toml` 改成對還原後的程式，5 條都抓到（比例不乘、track 的空間不扣尾端的內距、thumb 不算尾端的 margin、不放 thumb、垂直方向也照水平的量移動）。上面第 3 段記的量測是還原前那一版的。

### 第 4 段：SVG 的子樹（2026-12-07，不採用）

Linux x86_64（Fedora 45）。做過的那一版（`f6af2a4f`）和不採用的理由在 `README.md` 的第 4 段；量完之後程式還原，下面的測試和 `mutants-4.toml` 跟著拿掉，記錄留著。

**新的測試**：`layout` 的 `update::a_changed_svg_keeps_the_nodes_of_what_is_the_same`、`an_svg_node_is_laid_out_again_with_what_it_is_laid_out_from`、`a_resized_svg_with_a_view_box_keeps_its_nodes`、`an_svg_laid_out_again_as_big_has_the_content_it_had`、`a_nested_viewports_content_is_kept_while_the_viewport_is_as_big`（看的是哪些節點是上一次的那一個，和排了幾個：`LayoutUpdate::svg_nodes_laid_out`；每一步照舊和從頭建的樹比對）；`paint` 的 `paint_controller::an_svgs_last_fragment_let_go_of_leaves_the_states_of_the_nodes_it_shares`。

**mutation test**（`mutants-4.toml`，`cargo test -p layout -p paint`）：第一次 22 條抓到 21 條。沒抓到的是「樣式只比是不是同一份、不做深比對」：試了六種會重算樣式而結果相同的改法（沒有規則的 class、設成同一個值的屬性、`style` 屬性、祖先的規則、無關的屬性），樣式引擎都留著原本那一份，深比對沒有走到的情況，所以拿掉（clip 的比對也簡化成一個 `==`）。改完 20 條都抓到：整個沿用的三個條件、最外層和每一層的 viewport 比對（各自的「一律當成相同」和「一律不同」）、`same_but_children` 的五個欄位、子節點是不是上一次的那一個、子節點的數目、照位置、計數、盒子不把上一次的結果交下去、pre-paint 清狀態的兩個方向和狀態上記的那一次 pre-paint。

**找到的**：

- `paint` 的 pre-paint 用 SVG 節點的位址當 key 記狀態，放掉一個 fragment 時把它的節點的狀態都清掉。節點共用之後這不再成立，做法見 `README.md` 的第 4 段。現在的走訪都是先放掉舊的 fragment 再走新的，測試是手動把新的 fragment 搬到比較早走到的盒子底下做出來的。
- `<svg>` 自己的樣式或屬性改變時，它的盒子是重建的（測試裡看到：盒子沒有上一個 fragment），所以那時沒有沿用；容器改變大小、內容改變時才有。
- 樣式引擎重算出相同的樣式時留著原本那一份（上面的六種改法）。

**跑過的檢查**：`cargo test -p layout -p paint -p renderer`（`layout` 71 和 525；`paint` 10 和 315；`renderer` 161）、`cargo fmt --check`、`cargo clippy -p layout -p paint -p renderer --all-targets -- -D warnings`、`sanity.py` 七項、`test.py reftest`（168 個）、`test.py wpt svg css/css-masking html/rendering/replaced-elements`（345 個測試，9116 個檢查）：都沒有非預期的結果，交叉檢查沒有觸發。

**量測**（這一步 `f6af2a4f` 對它之前的 `30fe9f6b`，兩個版本輪流）。Speedometer 的五個 suite（各 3 輪、每輪 10 個 iteration；中位數和 95% 區間，ms）：

| Suite | 之前 | 之後 | 變化 |
| --- | --- | --- | ---: |
| React-Stockcharts-SVG | 74.7 (73.0–76.8) | 72.9 (70.7–75.3) | −2.3% |
| NewsSite-Next | 65.0 (63.2–66.2) | 64.6 (64.0–67.0) | −0.5% |
| NewsSite-Nuxt | 54.1 (52.9–54.8) | 54.7 (53.6–56.3) | +1.3% |
| TodoMVC-Svelte-Complex-DOM | 14.1 (13.8–14.3) | 14.4 (14.0–14.5) | +1.8% |
| Perf-Dashboard | 48.0 (46.9–48.8) | 47.6 (46.4–48.4) | −0.8% |

五個的幾何平均 −0.1%。有 SVG 的只有 Stockcharts；其他四個的變化和前幾段同樣的程式互比時一樣大（雜訊）。Stockcharts 三輪的區間有重疊，所以單獨再量一次，各 6 輪：75.4 (74.2–76.5) → 72.8 (71.4–73.8)，−3.4%（約 −2.6 ms），區間不重疊；每輪的中位數是 76.0、74.9、75.5、73.4、75.6、75.1 對 73.9、71.1、73.1、73.3、73.3、70.8。記憶體的峰值 430 對 431 MB。開始前估的是約 4 ms（重排 5.9 ms 的三分之二）：量到的是它的一半多，差的是比對本身、每個節點各自配置，和縮放那幾步只有三到四成的節點相同。

blink-perf 的十頁（各 3 輪）時間的幾何平均 +0.4%：十頁都沒有 SVG，八頁在 ±0.8% 以內，`nested-tables-with-overflow-auto` 和 `flexbox-deeply-nested-column-flow` 各 −2.0% runs/s（這一步沒有改到它們走的程式；同樣的程式編兩次，一頁可以差到這麼多）。

### 三段都不採用之後：box layout 剩下的時間在哪（2026-12-07）

`6f939034`（留下第 1、2 段）取樣五個 suite（`bench.py speedometer --sample --browser machopo`），box layout 的樣本照「這個工作是為了什麼」分（看整個 stack，不是看最裡面的函式），乘上沒取樣時的時間；ms，一個 iteration：

| 工作 | NewsSite-Next | NewsSite-Nuxt | React-Stockcharts-SVG | TodoMVC-Svelte-Complex-DOM | Perf-Dashboard |
| --- | ---: | ---: | ---: | ---: | ---: |
| 排版（taffy 的演算法和它呼叫的） | 10.7 | 9.3 | 0.5 | 0.4 | 2.2 |
| 建和更新 box tree | 2.6 | 2.4 | 0.3 | 0.5 | 1.6 |
| SVG（抓來源、排版） | 0.0 | 0.0 | 6.8 | 0.0 | 0.0 |
| 建 fragment | 1.1 | 0.8 | 0.3 | 0.3 | 0.4 |
| 釋放盒子 | 1.0 | 0.7 | 0.0 | 0.2 | 0.1 |
| 排版之後的走訪（overflow、scroller）和其他 | 0.6 | 0.3 | 0.0 | 0.2 | 0.6 |
| machopo 合計 | 16.1 | 13.5 | 7.9 | 1.7 | 4.7 |
| Chrome 合計（同一天稍早取樣的 Chromium） | 14.6 | 10.1 | 3.0 | 0.9 | 5.2 |

Chrome 的照同樣的方式分：NewsSite-Next 是排版 11.7、建和拆 layout tree 2.1、min/max sizes 0.8；NewsSite-Nuxt 是 8.1、1.4、0.5；Stockcharts 的 3.0 裡 SVG 佔 2.1。

讀到的：

- 20 個 suite 合計 box layout 差 Chrome 11.7 ms（68.6 對 56.8），其中 10.9 ms 在這三個 suite：Stockcharts +4.9、NewsSite-Nuxt +4.0、NewsSite-Next +2.0。其他 suite 大致和 Chrome 一樣。
- Stockcharts 差的就是 SVG（6.8 對 2.1）。
- NewsSite 兩個 suite，Chrome 自己也花 10–15 ms 排版；machopo 多的 1.5 和 3.4 ms，比第 5 段量到的「巢狀 flexbox 重複量大小」的上限（4.7 和 3.2 ms）小或差不多。Chrome 的 min/max sizes 只有 0.8 和 0.5 ms。NewsSite 的排版樣本有六成在 6 到 8 層深的 flexbox 裡。
- 建 box tree 兩個 NewsSite 合計 5.0 ms，Chrome 的建和拆 layout tree 是 3.5 ms（Chrome 的分法是照函式名猜的，只能當大概）：差距不在這裡。

### 整份做完時（2026-12-07）

這一節是第 1、2 段留下、第 6 段還沒加時量的；第 6 段之後的在最後一節。

`ee4f24c0`（留下第 1、2 段；第 3、4、5 段的程式都還原了）。Linux x86_64（Fedora 45），`rust-toolchain.toml` 釘的 toolchain：`cargo fmt --check` 乾淨；`cargo clippy --workspace --all-targets -- -D warnings` 乾淨；`cargo test --workspace` 63 個 binary、6446 個測試通過，0 個失敗；`sanity.py` 的七項都過。

**整套 Speedometer**（`bench.py speedometer`，各 10 個 iteration，Chrome for Testing 152.0.7977.82）：20 個 suite 合計 machopo 763.8 ms、Chrome 672.4 ms，比值的幾何平均 1.163（開始前 767.9 對 665.9，1.171）。這份每一段量的五個 suite：

| Suite | 開始前 | 做完 | Chrome | 比值 |
| --- | ---: | ---: | ---: | ---: |
| NewsSite-Next | 67.2 | 65.8 | 65.0 | 1.01 |
| NewsSite-Nuxt | 56.5 | 54.0 | 49.4 | 1.09 |
| React-Stockcharts-SVG | 75.0 | 74.7 | 61.4 | 1.21 |
| TodoMVC-Svelte-Complex-DOM | 14.3 | 14.3 | 10.0 | 1.43 |
| Perf-Dashboard | 47.1 | 47.8 | 45.7 | 1.05 |

**兩邊照種類取樣**（`bench.py speedometer --sample --iterations 5`；Chrome 那一側是同一天開始前取樣的 Chromium 的比例乘上這次 Chrome for Testing 的時間）：

| 種類 | machopo | Chrome | 差 | 開始前的差 |
| --- | ---: | ---: | ---: | ---: |
| JS | 305.4 | 245.8 | +59.6 | +63 |
| DOM | 107.9 | 72.6 | +35.3 | +33 |
| bindings | 23.9 | 6.5 | +17.4 | |
| GC | 31.7 | 14.8 | +16.9 | |
| paint | 54.7 | 38.5 | +16.2 | |
| box layout | 64.7 | 57.5 | +7.2 | +15.2 |
| HTML parse | 16.0 | 14.3 | +1.7 | |
| 文字 | 44.0 | 44.1 | −0.1 | |
| style | 58.3 | 60.7 | −2.4 | |
| V8 API | 14.3 | 19.4 | −5.0 | |

box layout 是 72.0 → 64.7 ms（Chrome 56.8 和 57.5），差從 +15.2 降到 +7.2。照 suite：NewsSite-Next 18.6 → 16.3（差 +1.4）、NewsSite-Nuxt 15.2 → 12.4（+2.3）、React-Stockcharts-SVG 7.8 → 8.2（+5.2）、TodoMVC-Svelte-Complex-DOM 2.3 → 1.9（+0.9）、TodoMVC-Preact-Complex-DOM 1.9 → 1.6（+0.8）；其他 15 個各 0.2 到 4.7 ms，合計比 Chrome 少。上一節的「20 個 suite 合計差 11.7 ms」是五個 suite 的新樣本和其他 15 個開始前的樣本混著算的，以這裡的為準。

這兩段動到的函式（20 個 suite 合計，ms）：`extend_overflow` 8.3 → 0，問 scrollable overflow 的（`scrollable_overflow`，現在讀一層）1.8；`BoxTree::release` 連同它底下的 5.1 → 4.3；`BoxTree::fragment`（照同樣的算法，配置和搬動算給它）5.2 → 5.5：它少了暫時的陣列，多了算每個 fragment 伸到哪裡，取樣裡分不開。machopo 最多的函式：taffy 的 `compute_flexbox_layout` 6.1、`BoxTree::fragment` 5.5、`BoxTree::release` 4.0、`lay_out_box` 3.0、taffy 的 block `compute_inner` 2.8、`SourceNode::lay_out`（SVG）2.2、`set_content` 2.2、`walk_element` 2.0。

**box layout 少的 7.3 ms 有一半搬到別的類**：`renderer` 的 `scroll::container_nodes`（每次 layout 之後走整棵 fragment tree 找捲動容器，取樣算在「other」）自己的時間從約 1.9 變成 5.8 ms，「other」一類 37.2 → 40.8。原本 `extend_overflow` 先把每個捲動容器底下走過，`container_nodes` 走到時 fragment 已經在 cache 裡；現在它是第一個碰每個 fragment 的，讀記憶體的成本算到它頭上（從樣本搬動的樣子推測的，沒有另外證實）。照 suite 看：NewsSite 兩個 suite 這兩個函式的樣本合計從 263、253 降到 65、68（巢狀的捲動容器底下原本重複走）；Complex-DOM 的幾個 suite 合計前後差不多（例如 Svelte 21 → 19、Preact 23 → 16、Lit 13 → 10），只是從一個函式搬到另一個。所以第 1 段淨省的約 4 ms，和整套的合計（767.8 → 763.8）對得上，集中在 NewsSite。剩下的這 5.8 ms 是「找捲動容器仍走整棵」：`README.md` 的「之後的可能」。

`docs/performance-gaps.md` 照這次的結果改寫了「整體」「各類」「每個 suite」和 box layout 的部分。

### 第 6 段：layout 之後只查捲動過的容器（2026-12-07）

Linux x86_64（Fedora 45）。收尾之後加的；做法在 `README.md` 的第 6 段。

**新的測試**：`renderer` 的 `scroll::tests::each_scrolled_container_is_clamped_to_its_own_range_after_a_layout`（七個有 offset 的元素：三層盒子裡的容器、容器和它裡面的容器、out-of-flow 的容器各 clamp 到自己的範圍並記下 `scroll` 事件；`overflow: visible` 的盒子、`display: none` 的元素和 inline 的元素丟掉 offset、不記事件；在範圍裡的不動）。原本呼叫 `clamp` 的三個測試改成帶著 box tree。

**mutation test**（`mutants-6.toml`，5 條，`cargo test --release -p renderer scroll::`：release build 沒有交叉檢查，抓到的都是測試自己抓的）：5 條都抓到（不見的容器留著 offset、不見的容器移到開頭而不是丟掉、不 clamp、一個都找不到、每個容器都用第一個的範圍）。交叉檢查（`assert_scrollers_as_walked`）自己沒有另外的測試：它比的是查到的和另外兩個呼叫的地方還在用的走訪。

**跑過的檢查**：`cargo test -p renderer -p layout -p paint`（`renderer` 162；`layout` 71 和 520；`paint` 10 和 314）、`cargo fmt --check`、`cargo clippy -p renderer --all-targets -- -D warnings`、`sanity.py` 七項、`test.py wpt css/css-overflow css/cssom-view css/css-scroll-anchoring css/css-scroll-snap css/css-position/sticky`（609 個測試、3170 個檢查，沒有非預期）、`test.py scenarios rtl-scroll scroll-anchoring sidebar-scroll`（4 次都過）；交叉檢查沒有觸發。

**量測**（這一步 `cb73eaed` 對它之前的 `2fb49360`，兩個版本輪流各 3 輪）。效益分散在每個 suite，所以量整套 Speedometer（每輪 10 個 iteration；中位數和 95% 區間，ms）：20 個 suite 合計 764.1 → 757.4（−6.7 ms），比值的幾何平均 0.990（−1.0%）。變化超過 1% 的：

| Suite | 之前 | 之後 | 變化 |
| --- | --- | --- | ---: |
| TodoMVC-Svelte-Complex-DOM | 13.9 (13.6–14.1) | 13.1 (12.8–13.4) | −5.4% |
| TodoMVC-Preact-Complex-DOM | 15.0 (14.1–15.3) | 14.5 (14.0–15.0) | −3.7% |
| NewsSite-Nuxt | 54.0 (53.2–54.7) | 52.0 (51.2–54.5) | −3.7% |
| NewsSite-Next | 65.5 (64.5–67.1) | 64.3 (63.3–65.3) | −1.8% |
| Charts-observable-plot | 35.1 (33.7–36.6) | 34.6 (34.2–35.9) | −1.6% |
| Editor-CodeMirror | 19.9 (19.4–20.2) | 19.7 (19.0–20.3) | −1.3% |
| TodoMVC-JavaScript-ES6-Webpack-Complex-DOM | 39.5 (38.9–39.9) | 39.0 (38.6–39.6) | −1.1% |
| TodoMVC-React-Complex-DOM | 30.1 (29.8–30.3) | 29.9 (29.4–30.7) | −1.0% |
| TodoMVC-Backbone | 21.0 (20.5–22.0) | 21.4 (20.8–21.9) | +1.7% |

其他 11 個在 ±0.8% 以內。20 個裡 15 個變快；區間不重疊的只有 Svelte（每輪 13.8、13.8、14.1 對 13.3、12.9、12.8），沒有哪個 suite 慢到區間分開（Backbone 每輪是 20.4、21.1、21.6 對 21.2、21.4、21.7）。合計少的 6.7 ms 和收尾時取樣看到的這趟走訪自己的 5.8 ms 差不多：讀記憶體的成本沒有再搬到別的走訪上。

blink-perf 的十頁時間的幾何平均 −0.7%：巢狀的 flexbox 三頁快 2.5% 到 3.0% runs/s（`flexbox-nested-rows-and-columns-auto-overflow`、`flexbox-deeply-nested-column-flow`、`flexbox-lots-of-data`），其餘七頁在 ±0.9% 以內。

### 第 6 段之後（2026-12-07）

`969890ad`（第 1、2、6 段）。`cargo fmt --check` 乾淨；`cargo clippy --workspace --all-targets -- -D warnings` 乾淨；`cargo test --workspace` 63 個 binary、6447 個測試通過，0 個失敗；`sanity.py` 的七項都過。

整套 Speedometer：開始前 767.9 ms，第 1、2 段之後 763.8 ms（對 Chrome 的 672.4，幾何平均 1.163），第 6 段對它前一步是 764.1 → 757.4 ms（−1.0%）。第 6 段之後沒有再和 Chrome 一起量、也沒有再照種類取樣（「已決定的事項」第 11 條）：上一節的各類數字是第 6 段之前的。

