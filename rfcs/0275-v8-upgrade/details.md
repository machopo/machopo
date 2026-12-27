# RFC 0275 的細節：V8 升到 16.0，打開它的 sandbox，之後跟著修正走

這份是 `README.md` 的補充，放支撐它的細節。`README.md` 裡的結論和決定以那邊為準，這裡不重複。

## 漏洞是怎麼數的

2026-12-27，讀 Chrome Releases 的「Stable Channel Update for Desktop」，數說明裡寫「in V8」的 CVE，同一個只算一次。

| 公告的日期 | High | Medium | Low | 合計 |
| --- | --- | --- | --- | --- |
| 2026-08-25 之後（15.2 沒有的上限） | 115 | 43 | 17 | 175 |
| 2026-11-17 之後（`rusty_v8` 158.1.0 沒有的上限） | 46 | 27 | 8 | 81 |

- Extended Stable 的公告不列 CVE，沒有算。
- 只數說明裡點名 V8 的；寫成別的元件、其實修在 V8 裡的沒有算到。
- **已經有人在利用的**，同一段時間裡和 V8 有關的有兩個：

| | 公告 | 15.2 分支上的修正 | 我們的 V8 |
| --- | --- | --- | --- |
| `CVE-2026-85046` | 2026-09-03 | `94c34b200ae9`，2026-09-01 | `js-call-reducer.cc` 和 `maglev-graph-builder.cc` 有內聯的 sort，沒有修正加的檢查 |
| `CVE-2026-87491` | 2026-09-08 | `74a4cfde7e45`，2026-09-03 | `wasm.tq` 還是舊的 `WasmGetOwnProperty` |

第二個修正的說明標著 `[sandbox]`，它的回歸測試（`regress-543557673.js`）一開始就用 `--sandbox-testing` 直接改 V8 的 heap：它是從「改得到 V8 的 heap」到「改得到 V8 的 heap 以外」的那一步。V8 沒開 sandbox 時，前者本來就等於後者。

16.0 的分支上兩個修正都在（`01ea1430edb0`，16.0.141.32）。

## 分支

2026-12-27 查 V8 的 repo 和 chromiumdash：

| V8 | Chrome | 最新的版本 | 最後一個修正 | Chrome 的狀態 |
| --- | --- | --- | --- | --- |
| 15.2 | 152 | 15.2.124.45 | 2026-10-14 | 退役 |
| 15.6 | 156 | 15.6.75.114 | 2026-12-23 | 現在的 Extended Stable |
| 15.8 | 158 | 15.8.62.113 | 2026-12-23 | 退役 |
| 15.9 | 159 | 15.9.128.74 | 2026-12-23 | 現在的 Stable |
| 16.0 | 160 | 16.0.141.32 | 2026-12-23 | 2027-01-05 進 Stable |

Extended Stable 的分支上修正不少：15.6 在 2026 年 11 月有 47 個、12 月到 23 日有 19 個。

## 試合併

2026-12-27，在暫存的 clone 裡用 `git merge-tree`，只看有沒有衝突，沒有編譯。

- **V8**：16.0 上三個檔案。`heap.cc`（embedder 的 heap 大小，上游拿掉了旁邊的判斷）、`cpp-marking-state.h`（include 的順序）、`minor-mark-sweep.cc`（上游在同一個地方加了 `NativeContext` 的處理）。15.8 上只有 `heap.cc`。
- **`rusty_v8`**：`BUILD.gn` 1 處、`array_buffer.rs` 5、`binding.cc` 6、`context.rs` 2、`platform.rs` 2、`shared_array_buffer.rs` 1、`template.rs` 3，另有 `v8` 的 submodule。有些是上游後來也加了同樣的東西（`Context::DetachGlobal`、resizable `ArrayBuffer`），用上游的。

沒有衝突不表示對：下面兩節是合併看不出來的。

## 介面的變化

15.8 到 16.0，`rusty_v8` 158.1.0 的 `binding.cc` 用到、16.0 拿掉或改了的（對過標頭檔，還沒有編過，編的時候可能再多）：

- `Context::SetEmbedderData`、帶 tag 的 `SetAlignedPointerInEmbedderData`：換成新的名字。embedder data 也搬進了 `NativeContext` 裡。
- callback info 的 `Data()`：回傳的型別從 `Value` 變成 `Data`。
- `ArrayBufferView::Buffer()`：換成 `GetBuffer()`，回傳 `ArrayBufferBase`，不一定是 `ArrayBuffer`。
- `RegExp::Exec`：回傳的型別從 `Object` 變成 `Value`。
- `IndexedProperty…CallbackV2` 這幾個型別的名字：拿掉了，用沒有 `V2` 的。

上游 `rusty_v8` 在 152.2.0 到 158.1.0 之間加的、可能擋下我們用法的：

- **handle 屬於哪個 isolate 的檢查**（#2090，451 行）：debug build 檢查每個 `Local`；`TracedReference` 和 `Eternal` 記住自己在哪個 isolate 設的，release 也檢查。我們的 `TracedSlot` 是自己的型別，不受影響；不經過 scope 就拿 handle 的路（`*_in_callback`），要確認過得了，也要看多出來的檢查貴不貴。
- `BackingStore::deref` 對 resizable 的回空的（#2118）：`bindings` 的 `src/buffer.rs` 靠它。
- cppgc 的 `Member` 的對齊（#2092）。

## 安全的假設

### 常數

用 15.2 和 16.0 的標頭檔各編一支印出數值的程式（`V8_COMPRESS_POINTERS`、31 位的 Smi、x86-64），比 fork 的 Rust 裡寫死的：

- **變了**：`kIsolateCppHeapPointerTableOffset` 776 → 760（`kExternalEntityTableSize` 從 48 變成 32）；`kNotInternalizedTag` 從 `1 << 5` 變成 `1 << 6`（`src/objects/instance-type.h`，不是公開的標頭檔）。
- **沒變**：isolate 的 embedder data 的位置（688）和格數、JS 物件的 header 的大小、map 裡 instance type 的位置、API 物件的 instance type 的範圍、字串的表示法的標籤和長度的位置、handle 的 index 和 tag 的 shift、`FunctionCallbackInfo` 和 `PropertyCallbackInfo` 的每一格、`TracedReference` 的大小。
- arm64 的沒有比：第 1 段改成由編譯器檢查之後，每個平台編的時候各自檢查。

### `bindings` 的 build script 檢查的 17 段

16.0 上找不到的 6 段：

| 檔案 | 變成什麼 | 要重看的 |
| --- | --- | --- |
| `v8-traced-handle.h`（`SetSlotThreadSafe`） | 多了 memory order 的參數，預設還是 relaxed | 論證裡的「relaxed」 |
| `v8-traced-handle.h`（`Reset`） | 寫入改成 release | 一樣是 assigning store；比之前強 |
| `v8-sandbox.h`（V8 自己的 wrap tag 從哪裡開始） | `0x6000` → `0x6f00` | 我們用的 `0x4000` 到 `0x5fff` 還在 embedder 的範圍（到 `0x6eff`） |
| `traced-handles-inl.h`（marking 中新建的 handle 要標記） | 多傳一個 isolate，條件和先後都沒變 | 只要改檢查的文字 |
| `cpp-heap.cc` 的兩段 | 我們自己的 patch | 搬過去之後會回來 |

`crates/bindings/soundness.md` 的其他假設（A1 到 A11、C1 到 C4）沒有自動的檢查，第 2 段逐條對照 16.0 的原始碼。

## 參考資料

- Chrome Releases：https://chromereleases.googleblog.com/
- Chrome 的版本和分支：https://chromiumdash.appspot.com/releases
- V8 的 repo：https://chromium.googlesource.com/v8/v8
- `rusty_v8` 的 release：https://github.com/denoland/rusty_v8/releases
