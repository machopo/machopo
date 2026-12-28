# RFC 0277 的進度：網頁上的 WebGL 1 和 2

<!-- 設計理由寫在 README.md，支撐決定的查證和量測寫在 details.md，目前仍然成立的限制寫在 docs/limitations.md。 -->

開始日期：2026-12-28

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 1a 指令的表和格式，過直接通道到 WebGL 的 thread，問問題和回答 | 完成 | 2026-12-28 |
| 1b `webgl` 這個 crate 和 JS 的介面：`getContext`、`clear`、shader、緩衝區、一個三角形、`getError` | 完成 | 2026-12-28 |
| 1c canvas 自己一層，圖在 Viz 裡上下翻過來，頁面的 frame 等它 | | |
| 1d 量：一批多大、在路上的上限、問一次要多久；照數字決定 | | |
| 1e 情境、fuzz、文件，整段的檢查 | | |
| 2 WebGL 1 | | |
| 3 WebGL 2 和其餘的擴充 | | |
| 4 `OffscreenCanvas` 和 worker | | |
| 5 預設打開 | | |

## 驗收

| 項目 | 怎麼驗證 |
| --- | --- |
| renderer 送的指令在 GPU process 由 ANGLE 照順序做：編 shader、連結、出錯，問了有回答 | `cargo test -p browser --test it webgl::`：兩側都是真的程式，中間是真的通道 |
| 一個 context 的錯只有它聽得到；送來不是指令的東西，那個 context 沒了，Browser 聽到壞訊息，別的 context 照樣畫 | 同上；`cargo test -p viz --lib webgl` |
| 輪流：一個 context 送很多時，別的不用等它全部做完 | `cargo test -p viz --lib webgl` |
| 在路上的有上限，renderer 滿了就等，GPU process 收到超過的是壞訊息 | 同上；`cargo test -p renderer --lib webgl::` |
| 網頁呼叫的變成對的指令；參數照 WebIDL 轉換；別種的物件是 `TypeError`；綁著的物件 GC 收不走，放掉的會刪掉 | `cargo test -p dom_js --test it webgl::`；`cargo test -p webgl` |
| 真的 machopo 裡，網頁編 shader、連結、畫三角形，錯誤聽得到；沒有打開時 `getContext` 是 `null`；GPU process 換掉時舊的 context 不見了，之後拿得到新的 | `cargo test -p shell --test it webgl::a_` |
| 指令寫成位元組再讀回來一樣；不是指令的位元組之後都不讀 | `cargo test -p protocol webgl` |

## 做過的檢查

### 1a（2026-12-28，Linux 這台筆電：Radeon 890M）

`protocol`、`gl_angle`、`viz`、`renderer`、`browser` 的測試全部通過；`viz` 的 WebGL 和兩側連起來的那個也用 lavapipe（`MACHOPO_GPU_ADAPTER=cpu`）跑過。clippy、`cargo fmt --check`、八個 `sanity.py`、`protocol_overview.py --check` 通過。

**找到的問題**：WebGL 1 的 context 一建好就帶著一個錯誤，新的圖也沒有清成透明（Linux）。WebGL 1 時 ANGLE 要打開 `GL_EXT_texture_storage` 才肯清 `RGBA8` 的共用圖。改成建圖時一起打開；Chromium 對每個 WebGL context 都開。之前的測試只用 WebGL 2 建圖，現在兩種都試。

**mutation test**：93 條。第一輪 83 條抓到 73 條，沒抓到的 10 條：

| 沒抓到的 | 怎麼處理 |
| --- | --- |
| 同一件事擋了兩、三次：關掉或不見了的 context 不再做事、不再說話；沒有人問時來的回答；大小是 0 的 canvas（配圖那一層本來就不收） | 多的檢查拿掉，只留一個；留下的這次都抓到了 |
| 還有事要做的 context 排在新來的前面還是後面 | 兩種都公平，差一則訊息；合成一行 |
| 沒有指令的一批不算大小 | 補了測試 |
| 建 context 時 ANGLE 已經有錯，照樣給網頁用 | 只有 ANGLE 或驅動出錯時才會發生，故意造成不了；上面的問題就是它抓到的。記在 `docs/test-gaps.md` |

改完之後對改過的地方再跑 10 條，全部抓到。

### 1b（2026-12-28，同一台）

`webgl`、`dom`、`dom_api`、`dom_api_macros`、`dom_js`、`dom_wasm`、`renderer`、`protocol`、`browser`、`viz` 的測試，`shell` 的單元測試和 `webgl::`、`canvas` 的整合測試全部通過。WPT 的五個 canvas 目錄（`the-canvas-element`、`canvas-host`、`canvas-context`、`manual/imagebitmap`、`the-offscreen-canvas`）429 項沒有退步。clippy、`cargo fmt --check`、八個 `sanity.py`、`protocol_overview.py --check` 通過。

**和原本想的不同的地方**：

- **有沒有 WebGL，Browser 給 renderer 通道時就說**（`FromBrowser::Channel` 的 `webgl`）：沒有打開驅動時 `getContext` 當場是 `null`，不用去問。
- **`getContext` 的選項是一個 dictionary**，裝著 2D 和 WebGL 的成員（和 Blink 一樣）：不這樣的話，要先知道是哪一種 context 才讀得了選項，讀的順序就和 Chrome 不同。
- 三種物件（緩衝區、shader、program）共用一個 GC 型別，照種類分成三個 interface。

**留到後面的**：

| 什麼 | 什麼時候 |
| --- | --- |
| 畫的圖顯示出來；一個 task、一個 frame 結束時真的有送出去，由看畫面的測試守住（拿掉它，現在的測試因為會問 `getError` 而看不出來）；canvas 換大小 | 1c |
| `bufferData` 的資料先從 JS 複製出來、再複製進那一批，多一次 | 1d 量了再說 |
| `antialias`、`depth`、`stencil`；太大的 canvas 畫小一點；`webglcontextlost`、`webglcontextcreationerror`；`WebGLObject` 的 `label` | 第 2 段 |
| WebGL 1 和 2 共用的成員寫一次就好（介面表的 mixin）：現在只有一個 interface 用 | 第 3 段 |

**mutation test**：102 條，`webgl` 的 56 條、`dom` 和 `dom_api` 的 41 條、通道和 GPU process 換掉的 5 條。後 41 條一次編進去、執行時用環境變數選一條，只編一次。第一輪沒抓到的：

| 沒抓到的 | 怎麼處理 |
| --- | --- |
| context 不見了還記指令；已經沒了的物件再說一次沒了 | 多的檢查，拿掉 |
| 一批放不下時前面的先送；太長的 shader；問了才知道不見了；沒刪掉的物件沒人用時留著；同一個 program 刪兩次時 shader 只放一次；`flush()` 當場送 | 補了測試，都抓到了 |
| context 不見時不丟掉還沒送的那一批；一個 task 裡同一個 context 記兩次 | 等價：只差記憶體，送的時候一樣沒有東西 |
