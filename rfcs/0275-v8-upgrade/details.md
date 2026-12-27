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

| | 公告 | 15.2 分支上的修正 | 我們當時的 V8 |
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

開始之前（2026-12-27）在暫存的 clone 裡用 `git merge-tree`，只看有沒有衝突，沒有編譯。

- **V8**：16.0 上三個檔案。`heap.cc`（embedder 的 heap 大小，上游拿掉了旁邊的判斷）、`cpp-marking-state.h`（include 的順序）、`minor-mark-sweep.cc`（上游在同一個地方加了 `NativeContext` 的處理）。15.8 上只有 `heap.cc`。
- **`rusty_v8`**：`BUILD.gn` 1 處、`array_buffer.rs` 5、`binding.cc` 6、`context.rs` 2、`platform.rs` 2、`shared_array_buffer.rs` 1、`template.rs` 3，另有 `v8` 的 submodule。有些是上游後來也加了同樣的東西（`Context::DetachGlobal`、resizable `ArrayBuffer`），用上游的。

沒有衝突不表示對：下面兩節是合併看不出來的。

## 和 Deno 脫鉤

V8 和 `build` 以前用的是 Deno 改過的版本，那兩份只跟到 15.8。逐一看過 Deno 的修改，需要的才留：

| 修改 | 怎麼處理 |
| --- | --- |
| V8：Apple Silicon 上 `mprotect` 會失敗，V8 卻當成錯誤 | 留著，macOS 要靠它 |
| V8：`rusty_v8` 的目錄結構裡，googletest 的設定會重複宣告 | 不用：`.gn` 的 `root_patterns` 只載入我們要編的目標 |
| V8：讓編好的 V8 能連進共享函式庫（`V8_TLS_USED_IN_LIBRARY`） | 不用：machopo 只連執行檔。關掉之後在 Linux 上讀「目前的 isolate」不必經過函式呼叫，和 Chrome 一樣 |
| V8：riscv 的一個警告 | 不用：不是我們的平台 |
| `build`：產生 `gclient_args.gni` 和 `LASTCHANGE.committime` | `build.rs` 在 `gn gen` 之前寫（`machopo/gclient_files.py`），`build` 的 `.gitignore` 本來就忽略它們 |
| `build`：bindgen 那一步看到環境變數 `TARGET` 就停 | `build.rs` 執行 ninja 時拿掉它 |
| `build`：musl、Windows 的 ARM | 不用：不是我們的平台 |
| `build`：Windows 的 SDK 退回 GitHub 的機器有的那一版 | 不用：CI 裝 Chromium 指定的那一版，和 ANGLE 的 fork 一樣 |

V8 16.0 新用了 BoringSSL（只為了 SHA-256）：用 V8 給的開關關掉，換成它自己的實作，因為 machopo 連的 aws-lc 有同名的函式。

`rusty_v8` 為 Deno 和 Node 改掉的 V8 設定也回到 V8 的預設，也就是 Chrome 的：

| 設定 | Deno 為什麼要 | 拿掉的好處 |
| --- | --- | --- |
| `v8_enable_javascript_promise_hooks` | `node:async_hooks` | promise 的每一步少檢查一個開關。fork 裡測它的兩項測試標成 `#[ignore]` |
| `v8_promise_internal_field_count = 1` | 同上 | 每個 promise 少一格 |
| `v8_array_buffer_internal_field_count = 2`、`v8_array_buffer_view_internal_field_count = 2` | Node 的 `Buffer` | 每個 `ArrayBuffer` 和 view 少兩格 |
| `v8_enable_private_mapping_fork_optimization` | `fork()` 之後不複製 heap | machopo 不 `fork()` |

編好的函式庫不帶除錯資訊（`symbol_level = 0`）：Chromium 原本的 `build` 在 `symbol_level = 1` 時會多寫內嵌函式的行號，函式庫是 381 MB，而 V8 的機器碼只有 43 MB；拿掉後是 153 MB，比 15.2 的 217 MB 小。函式的名字還在，crash 的 stack 和 `perf` 照樣看得懂。

其他工具也用 V8 的 `DEPS` 指定的，不用另外裝：編譯器和 bindgen 要的 libclang 都由 `build.rs` 下載。所有 submodule 用 `rusty_v8` 本來就有的 `tools/update_deps.py` 換到 `DEPS` 的 commit。

## 介面的變化

15.8 到 16.0 之間，`rusty_v8` 158.1.0 用到而 V8 改了的。編譯器會說的：

- `Context::SetEmbedderData`、帶 tag 的 `SetAlignedPointerInEmbedderData`：換成新的名字。
- callback info 的 `Data()`：回傳的型別從 `Value` 變成 `Data`。
- `ArrayBufferView::Buffer()`、`WasmMemoryObject::Buffer()`：換成 `GetBuffer()`，回傳 `ArrayBufferBase`，不一定是 `ArrayBuffer`。
- `RegExp::Exec`：回傳的型別從 `Object` 變成 `Value`，沒有符合時是 `null`。
- `IndexedProperty…CallbackV2` 這幾個型別的名字：拿掉了，用沒有 `V2` 的。

編得過、跑測試才看得到的：

- context 的 embedder data 固定 5 格（V8 的 `v8_embedder_data_array_size`），不再自動長大；`rusty_v8` 自己用掉兩格。machopo 只用 `rusty_v8` 的 slot，不受影響。
- `v8::External` 的指標帶型別的標記，V8 會檢查，fast API 只認其中一個：`binding.cc` 一律用那一個。machopo 兩樣都沒用。
- 串流編譯 WebAssembly 完成時，V8 改在自己的 task 裡通知，不在 `finish()` 裡。machopo 不用串流編譯。
- **V8 不准執行 JS 的地方，也不准從 C++ 建構或呼叫 API 的 function**（`Builtins::InvokeApiFunction`），否則中止 process；15.2 只擋 JS 的。讀 structured clone 時建 `DOMException` 就碰到了：網頁把它 `postMessage` 出去，收的 renderer 就中止。template 標成沒有副作用的可以建構，所以 `dom_js` 的 `DOMException` 和 `QuotaExceededError` 都標了，它們只寫自己剛建的物件；Blink 160 也這樣（`V8ObjectConstructor::NewInstance` 用 `kHasNoSideEffect`）。其他從 structured clone 讀回來的物件用 `ObjectTemplate` 建，不經過這個檢查。
- **打斷 script 的 callback（`RequestInterrupt`）裡也不准執行 JS**（`v8_disallow_js_in_api_interrupts_is_checked`，預設開）。我們只有 DevTools 用它，會打斷 script 的命令和 Blink 160 的一樣，都不執行網頁的 JS。

- **Linux 上 V8 多用了三個系統呼叫**，renderer 的 sandbox 都不准，process 一碰到就結束，每個頁面都打不開。`shell` 的 `renderer_sandbox` 放行，參數和 Chromium 的 sandbox 限得一樣（`RestrictGetSetpriority`、`RestrictArchPrctl`）：
  - `getpriority`、`setpriority`（`default-worker-threads-task-runner.cc`）：worker 改成有工作才開，開的時候看自己的優先權和送工作來的 thread 的，不對就改回來。只准對自己這個 thread。
  - `arch_prctl(ARCH_GET_UNTAG_MASK)`（x64）：每個 isolate 建指標表時（`ExternalEntityTable::Initialize`）確認處理器不會忽略標籤用的位元。只准問這一項。

上游 `rusty_v8` 在 152.2.0 到 158.1.0 之間加的、可能擋下我們用法的：

- **handle 屬於哪個 isolate 的檢查**（#2090，451 行）：debug build 檢查每個 `Local`；`TracedReference` 和 `Eternal` 記住自己在哪個 isolate 設的，release 也檢查。我們的 `TracedSlot` 是自己的型別，不受影響；不經過 scope 就拿 handle 的路（`*_in_callback`）也過得了，多出來的檢查量不出來（`progress.md` 的「每次呼叫 DOM」）。
- `BackingStore::deref` 對 resizable 的回空的（#2118），因為 script 可以在借用期間縮小它。`bindings` 的 `src/buffer.rs` 改用 `as_slice_unchecked`：借用期間只複製 bytes，不執行 script。
- cppgc 的 `Member` 的對齊（#2092）。

### 給 V8 的 flag

Chrome for Testing 160 的 renderer（`--print-flag-values`）和 V8 16.0 的預設比。它會套用 Chrome 正在試的設定，加上 `--disable-field-trial-config` 才是 Chrome 的預設；兩者差 7 項：

| flag | V8 16.0、Chrome 的預設 | Chrome 正在試的 |
| --- | --- | --- |
| `max-valid-polymorphic-map-count` | 4 | 10 |
| `turbolev`，和跟著它的 `forin-enumerator-holder` | 關 | 開 |
| `always-specialize-for-script-context`、`fast-null-proto-literals` | 關 | 開 |
| `scavenger-fast-growth`、`shrink-string-table` | 關 | 開 |

原本照 Chrome 152 給的四項：`sparkplug-plus` 和 `homomorphic-ic` 已經是 V8 的預設，`no-additive-safe-int-feedback` Chrome 不給了，只剩 `max-valid-polymorphic-map-count=10`。換完之後 machopo 和 Chrome 的預設只差兩項：這一項，和我們固定關著的 `single-threaded-gc-in-background`（理由在 `bindings` 的 `platform.rs`）。Turbolev（用 Maglev 的前半和 Turboshaft 的後半，取代 TurboFan 當最高的一層）在 V8 的 `main` 上從 2026-12-15 起預設開，會跟著下一條 Extended Stable 的分支進來。

### macOS 上的連結

fork 的 CI 只編函式庫、不連結成執行檔，所以到了在 Mac 上編 machopo 才發現缺兩樣，15.2 都沒有這個問題：

- **`libc++abi`**（`___cxa_throw`、`std::runtime_error`……，48 個符號）：Chromium 的 `buildtools` 在 Apple 的平台上改用系統的，不再編進函式庫。GN 記下要連結它，但我們拿到的是靜態的函式庫，`rusty_v8` 的 `build.rs` 沒有跟著說。
- **`___arm_tpidr2_save`**：V8 用 SME2 做 `Uint8Array.prototype.toHex` 的程式要，在 clang 自己的執行環境（`libclang_rt.osx.a`）裡；rustc 用 `-nodefaultlibs` 連結，不會帶它。

由 fork 的 `build.rs` 連結這兩個。函式庫沒有變，所以還是同一個 release，只換了精簡 commit。

## 安全的假設

### 常數

用 15.2 和 16.0 的標頭檔各編一支印出數值的程式（`V8_COMPRESS_POINTERS`、31 位的 Smi、x86-64），比 fork 的 Rust 裡寫死的：

- **變了**：`kIsolateCppHeapPointerTableOffset` 776 → 760（`kExternalEntityTableSize` 從 48 變成 32）；`kNotInternalizedTag` 從 `1 << 5` 變成 `1 << 6`（`src/objects/instance-type.h`，不是公開的標頭檔）。
- **沒變**：isolate 的 embedder data 的位置（688）和格數、JS 物件的 header 的大小、map 裡 instance type 的位置、API 物件的 instance type 的範圍、字串的表示法的標籤和長度的位置、handle 的 index 和 tag 的 shift、`FunctionCallbackInfo` 和 `PropertyCallbackInfo` 的每一格、`TracedReference` 的大小。
- arm64 的沒有比：改成由編譯器檢查之後，每個平台編的時候各自檢查。

### `bindings` 的 build script 檢查的 17 段

16.0 上找不到的 6 段：

| 檔案 | 變成什麼 | 要重看的 |
| --- | --- | --- |
| `v8-traced-handle.h`（`SetSlotThreadSafe`） | 多了 memory order 的參數，預設還是 relaxed | 論證裡的「relaxed」 |
| `v8-traced-handle.h`（`Reset`） | 寫入改成 release | 一樣是 assigning store；比之前強 |
| `v8-sandbox.h`（V8 自己的 wrap tag 從哪裡開始） | `0x6000` → `0x6f00` | 我們用的 `0x4000` 到 `0x5fff` 還在 embedder 的範圍（到 `0x6eff`） |
| `traced-handles-inl.h`（marking 中新建的 handle 要標記） | 多傳一個 isolate，條件和先後都沒變 | 只要改檢查的文字 |
| `cpp-heap.cc` 的兩段 | 我們自己的 patch | 搬過去之後就回來了 |

`crates/bindings/soundness.md` 的其他假設（A1 到 A11、C1 到 C4）沒有自動的檢查，逐條對照過 16.0 的原始碼。

## 參考資料

- Chrome Releases：https://chromereleases.googleblog.com/
- Chrome 的版本和分支：https://chromiumdash.appspot.com/releases
- V8 的 repo：https://chromium.googlesource.com/v8/v8
- `rusty_v8` 的 release：https://github.com/denoland/rusty_v8/releases
