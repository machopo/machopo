# RFC 0177 的進度：paint 這一側的成本：哪些捲動容器成為 layer

開始日期：2026-12-08；完成日期：2026-12-08（Linux x86-64，Fedora 45，AMD Ryzen AI 9 HX 370）。最後一次改程式的 commit（`57d47f22`）上跑過 `cargo test --workspace`（6576 個通過、0 個失敗）、`cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings` 和 `sanity.py` 的七項；之後只改文件。macOS 沒有驗證。

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 1. 只有使用者捲得動的容器成為 layer | 完成（留） | 2026-12-08 |
| 2. 分 layer 和 raster invalidation | 不做（重新取樣之後：`details.md` 的「第 1 段做完之後重新取樣」；README 的已決定的事項 4） | |
| 3. 記錄 display item | 不做（同上） | |

## 驗收

| 項目 | 怎麼驗證 |
| --- | --- |
| 使用者捲不動的容器不是 layer，捲得動的照舊；照軸判斷 | `cargo test -p paint only_a_scroller_the_user_can_scroll_is_a_layer` |
| `scrolling=no` 的子 frame 的 viewport 不是 layer | `cargo test -p paint a_child_frames_viewport_the_user_cant_scroll_is_no_layer`、`cargo test -p renderer --lib a_child_frame_only_script_scrolls_is_painted_again` |
| script 捲使用者捲不動的容器：畫面、damage 的範圍、hit test 跟著變 | `cargo test -p renderer --lib a_container_only_script_scrolls_is_painted_again_where_it_scrolls` |
| 它裡面的 sticky 盒子畫在黏住的地方 | `cargo test -p renderer --lib a_sticky_box_in_a_container_only_script_scrolls_is_painted_where_it_sticks` |
| 子 frame 在這種容器裡：它的範圍被容器的 clip 裁掉、在 document 的空間 | `cargo test -p paint a_child_frames_canvas_is_cut_by_its_clips` |
| 網頁看到的行為不變 | `python3 scripts/test.py wpt css/css-overflow/ css/cssom-view/ css/css-position/ css/CSS2/visufx/`、`python3 scripts/test.py reftest`、`python3 scripts/test.py scenarios` |
| 區域那一趟和 paint 階段少做了工 | 改之前和之後的 trace（`details.md` 的「第 1 段做完之後的 trace」）、整套 Speedometer 和重新取樣（`details.md` 的「第 1 段做完之後重新取樣」） |

## 做過的檢查

### 排程前（2026-12-08，Linux x86-64）

- 取樣照階段拆開、區域那一趟的輸入、把規則暫時換掉的實驗：`details.md` 的「取樣（2026-12-08）」「區域那一趟的輸入」「實驗」。
- 讀了 Chromium、WebKit 和 Firefox 的規則（`details.md` 的「參考資料」）。

### 1（2026-12-08，Linux x86-64，Fedora 45，AMD Ryzen AI 9 HX 370）

做了什麼：`user_can_scroll`（某個軸使用者可以捲、而且那個軸有東西可捲）從 `paint` 的 hit test 搬到 `ScrollNode` 上；`paint::composited_scrollers` 的條件從「有東西可捲」換成它。其他問「是不是 layer」的地方都從 `composited_scrollers` 的結果來，沒有改。不是 layer 的容器被 script 捲時重新 paint 的路（`FrameView::containers_moved`）本來就有，沒有改；這一段給它補了測試。

新的測試：

- `paint` 的 `only_a_scroller_the_user_can_scroll_is_a_layer`：`overflow: auto` 是；`overflow: hidden` 不是；`overflow-x: auto; overflow-y: hidden` 只有直向溢出不是、橫向溢出是；反過來也是。不是 layer 的，整頁只有 document 的那一個 layer，內容在容器的 clip 底下。
- `paint` 的 `a_child_frames_viewport_the_user_cant_scroll_is_no_layer`：子 frame 使用者捲不動時 viewport 不是 layer、main thread 的區域是空的；捲得動時是 layer。
- `renderer` 的 `a_container_only_script_scrolls_is_painted_again_where_it_scrolls`：`overflow: hidden` 的容器沒有自己的 layer；script 捲它之後重新 paint，把那一個 layer 的 display list 實際 raster 出來，原本紅色的地方是綠色；invalidation 剛好是容器的框；hit test 找到捲進來的元素；捲到同一個位置不重畫。
- `renderer` 的 `a_sticky_box_in_a_container_only_script_scrolls_is_painted_where_it_sticks`：容器被 script 捲過之後，sticky 盒子畫在容器的頂端。
- `renderer` 的 `a_child_frame_only_script_scrolls_is_painted_again`：`scrolling=no` 的子 frame 被 script 捲之後重新 paint；捲得動的是 layer、不重新 paint。

改了的測試：

- `paint` 的三個原本拿 `overflow: hidden` 的容器當「是 layer 的容器」：`layerize::a_sticky_box_the_compositor_moves_is_a_layer` 和 `layerize::the_documents_layer_stays_first_out_of_an_effect_handed` 改成 `overflow: auto`；`child_frames::a_child_frames_canvas_is_cut_by_its_clips` 改成三種都測（`clip` 和 `hidden` 被裁、在 document 的空間；`auto` 完整、在容器的空間）。
- 11 份 machopo 自己的 reftest 的標題是「scroller 是自己的 layer」、容器卻是 `overflow: hidden`（`effects/` 的 `opacity-scroller`、`blur-scroller`、`shadow-scroller`、`clip-path-scroller`、`clip-path-circle-scroller`、`rounded-in-rounded-scroller`，`transforms/` 的 `scroller-turned`、`scroller-turned-rounded`、`scroller-quarter-turn`、`scroller-scaled`、`scroller-scaled-blur`）：新的規則下它們照樣通過，但測不到 layer 那條路了，所以 `#scroller` 改成 `overflow: auto`（machopo 不畫捲軸，畫面一樣）。

mutation test（10 條，全部抓到；spec 在做完時刪掉了）：

| 弄壞了什麼 | 哪個測試失敗 |
| --- | --- |
| 有東西可捲的容器都是 layer（原本的規則） | `only_a_scroller_the_user_can_scroll_is_a_layer`、`a_child_frames_viewport_the_user_cant_scroll_is_no_layer`、`a_child_frames_canvas_is_cut_by_its_clips` |
| 橫向溢出不看橫向使用者能不能捲 | `only_a_scroller_the_user_can_scroll_is_a_layer`、`a_container_the_user_cant_scroll_is_left_out`、`a_child_frames_canvas_is_cut_by_its_clips` |
| 直向溢出不看直向使用者能不能捲 | 上面三個，加 `a_child_frames_viewport_the_user_cant_scroll_is_no_layer`、`the_region_is_cut_by_the_clips_outside_not_by_the_viewport` |
| 橫向能捲配直向溢出 | `only_a_scroller_the_user_can_scroll_is_a_layer`、`a_container_the_user_cant_scroll_is_left_out` |
| 直向能捲配橫向溢出 | `paint` 的 48 個（直向捲的容器都不是 layer 了） |
| 兩個軸都要 | `paint` 的 48 個 |
| 橫向剛好沒有東西可捲也算 | `scrollers_with_nothing_to_scroll_or_scaled_to_nothing_stay_painted`、`only_a_scroller_the_user_can_scroll_is_a_layer` 等 7 個 |
| 直向剛好沒有東西可捲也算 | 同上的 7 個 |
| 區域把使用者捲不動的容器也放進去 | `a_container_the_user_cant_scroll_is_left_out`、`a_container_with_nothing_to_scroll_is_left_out`、`a_child_frames_viewport_the_user_cant_scroll_is_no_layer`、`the_region_is_cut_by_the_clips_outside_not_by_the_viewport` |
| 不是 layer 的容器被捲之後不重新 paint | `renderer` 的 `a_container_only_script_scrolls_is_painted_again_where_it_scrolls`、`a_child_frame_only_script_scrolls_is_painted_again`（sticky 的那個照樣通過：sticky 的位移變了本來就會重新 paint） |

WPT 和 reftest：

- `css/css-overflow/`、`css/cssom-view/`、`css/css-position/`、`css/CSS2/visufx/`：沒有非預期的結果。
- `css/css-overflow/text-overflow-012`、`022`：`docs/limitations.md` 原本說它們因為這條限制而差 1 級。這台機器上它們照舊失敗，但原因不是 layer：U+0E01 畫成缺字的方框，比 reference 的字寬，省略號的位置不同，差幾百個像素。預期結果不動（macOS 通過、其他失敗），`.ini` 的註解改成現在看到的原因。有泰文字的 Linux 上它們可能變成通過，CI 看到再改預期。
- machopo 自己的 reftest 全部、情境全部：通過。macOS 上照平台分的預期結果沒有驗證（這台是 Linux）。

整個階段的檢查：`cargo fmt --check` 第一次抓到兩個檔案的排版，跑 `cargo fmt` 之後通過，`paint` 的測試和 mutation test 重跑過；commit 之後 `cargo test --workspace`、clippy、fmt 和 `sanity.py` 的七項再跑一次，都通過。

不穩定的測試：commit 之後的 `cargo test --workspace` 前兩次在 `shell` 的 `script::an_idle_deadline_is_the_callbacks` 失敗（父 frame 的 function 拿到的 `timeRemaining()` 不在 (0, 50] 裡），單獨跑 5 次、整個 `shell` 的整合測試跑 4 次都通過，第三次整個 workspace 也通過。是之前幾份 RFC 的 `progress.md` 記過的那一項（idle callback 的期限在機器忙的時候用完），那一頁沒有捲動容器，和這份 RFC 改的東西無關；沒有另外查。

量測（`details.md` 的「第 1 段做完之後的 trace」）：四個 suite 的 trace 上，區域那一趟 6.38 → 0.10 ms，`PaintArtifactCompositor::Update` 4.15 → 2.66、2.76 ms，paint 整個階段 20.4 → 12.2、12.7 ms（每個 iteration；改之後量兩次）。

### 1 之後重新取樣（2026-12-08，Linux x86-64）

整套 Speedometer（使用者要求）：machopo 全部 729.8 → 711.1 ms／iteration，各 suite 對沒有 PGO 的 Chromium 的比值的幾何平均 0.924 → 0.895；paint 這一類 56.4 → 47.0（Chromium 48.0）；layout 之後的工作照階段合計 60.1 → 48.3（Chromium 57.5）。兩次的時間各只量了一輪。拆解在 `details.md` 的「第 1 段做完之後重新取樣」。
