# RFC 0173：binding 那一層剩下的成本

- 開始日期：2026-12-08
- 狀態：🚧 已排程：2026-12-08
- 細節：`details.md`（開始前的取樣、三家的逐項比較）
- 進度：`progress.md`

## 摘要

JS 呼叫 DOM 的那一層（callback 的外殼、參數和回傳值的轉換、wrapper 的查找和建立）在 Speedometer 上是沒有 PGO 的 Chromium 的 1.16 倍（5 個 iteration 的樣本 879 對 760），不是各類的表上「bindings」那一列看起來的 3.5 倍：那一列只算 Rust 那一半，Blink 的 callback 呼叫的 V8 算在另一列，兩列要合起來比。差距分散在 186 個函式裡，沒有一個大的熱點；建 wrapper、字串、呼叫 script 三組已經比沒有 PGO 的 Chromium 少。

這份照量到的大小，分段拿掉找得到的、可以不做的工：先做 indexed getter 的那條路（`HTMLCollection[i]`）和成員的 callback 進出時存的暫存器；overload 的分派、字串快取的回收、constructor 的 dictionary 三段等前兩段量完再決定做不做。五段找得到的合計約 60 到 95 個樣本（每個 iteration 2.5 到 4 ms，Speedometer 合計的 0.3% 到 0.5%）。到目標（沒有 PGO 的 Blink 的 0.77 倍，約 585 個樣本）要少 294 個；剩下的是兩邊都付給 V8 的工（替新的 wrapper 配一格指標表、複製 boilerplate、字串轉換），這份不碰。

## 動機

2026-12-08 重新取樣（machopo `7420e992`；沒有 PGO 的 Chromium 是 Fedora 的 158；20 個 suite 各 5 個 iteration；表和方法在 `details.md`）：

- 各類的表上「bindings」是 23.1 ms 對 6.6 ms，「V8 API」是 13.8 ms 對 18.7 ms。分類照 stack 上最內層說得出種類的 frame：machopo 的 `dom_js`、`bindings`、rusty_v8 的 Rust 算「bindings」，Blink 的 callback 自己很薄、大部分時間在它呼叫的 V8 裡，算「V8 API」。合起來是 36.9 ms 對 25.3 ms（右邊照 Chrome for Testing 的時間換算）；照原始的樣本數是 879 對 760，1.16 倍。
- 追平有 PGO 的 Chrome，這一層要少約 11.5 ms（合計 739.5 ms 的 1.6%）。
- 照做的事分組（樣本數，machopo 對 Chromium）：

  | 組 | machopo | Chromium |
  | --- | ---: | ---: |
  | 建新的 wrapper | 160 | 185 |
  | 字串（參數、回傳值、快取） | 143 | 165 |
  | 呼叫 script（listener、timer、rAF） | 124 | 155 |
  | constructor 和 dictionary | 72 | 58 |
  | indexed 和 named 的外殼 | 52 | 3 |
  | overload 的分派 | 27 | 6 |
  | 成員的外殼（trampoline、front、取 isolate 的狀態） | 276 | 174 |
  | 其他 | 25 | 14 |
  | 合計 | 879 | 760 |

- 最大的單一項目是 TodoMVC-jQuery 的 `HTMLCollection[i]`：整條路（所有類別）217 個樣本，Chromium 的 `CallIndexedGetter` 底下約 150。
- 「成員的外殼」多 102 個樣本。machopo 這邊的 276 個包含 inline 進 callback 的 DOM 操作本身（照原始碼的行估約一到兩成，產生的程式都記在同一行、分不乾淨）；Blink 的 callback 也 inline 簡單的 getter，所以兩邊都沒有扣。逐條指令的差在之前量過（`nodeType` 的 callback 52 條對 Blink 約 17 到 23 條，RFC 0097 的 `measurements.md`）。

目標：

1. 拿掉 indexed getter 那條路上可以不做的工。
2. 拿掉成員的 callback 進出時可以不做的工。
3. 每一段量樣本數和 `bench.py calls` 的指令數；量不到、或效益不夠換多出來的程式的不留。

**不在範圍內**（之前決定過，這次的數字沒有改變理由）：

- unwrap 不比型別的 tag（出錯是記憶體錯亂、只能靠審查；RFC 0097）。
- cage 的檢查、標記中的旗標（RFC 0097，2026-11-13）。
- 便宜的 root（RFC 0098 的決定 20，2026-11-14）。
- 讓 V8 在操作裡配置（RFC 0097）。
- V8 的 Fast API call 和每個成員專用的 thunk（RFC 0061 的決定 2，2026-10-20；RFC 0088、0089 再確認過）。這次 canvas 2D 的成員的 callback 自己只佔所有 callback 的樣本的 5%（718 個裡 37 個）。
- isolate 只有一個 realm 時不判斷新 wrapper 的 realm（RFC 0097，2026-11-13）：第 1 段提的是另一件事，判斷的結果不變、只是不經過 V8。
- 型別的 tag 改成編譯期的常數（估每次呼叫 4 到 6 條指令）：要改 `elise` 分配型別編號的方式、發一版 release；記在「之後的可能」。
- 參數的字串不轉成 UTF-8（`converted_string_arg` 底下 57 個樣本）：是 DOM 的字串怎麼存的問題，不是這一層的。
- 建 wrapper 時 V8 自己的工（`TryAllocateEntry`、`CopyJSObjectWithAllocationSite`、`GlobalizeTracedReference`，machopo 合計 106 個樣本，Chromium 105）。

## 設計概要

網頁看不到任何行為的改變。改 `dom_js`、`bindings` 的人看到的是：indexed getter 給節點新的 wrapper 時不再向 V8 要目前的 global 再 unwrap；成員的 callback 裡冷的路（建 scope、丟例外、建新的 wrapper）搬到 callback 外面的函式，callback 自己不用替它們存暫存器。

## 詳細設計

各段的做法在那一段開始前定。現在知道的：

### 第 1 段：indexed getter 的路

`HTMLCollection[i]` 拿到沒有 wrapper 的元素時（jQuery 的 TodoMVC 每次 `innerHTML` 之後都是）：

- `InfoOp::root_node` 判斷新 wrapper 屬於哪個 realm：向 V8 要目前的 context 的 global（`GetCurrentContext`、`Context::Global`）、unwrap 成 `Window`（指標表的一次讀取加檢查）、讀它的文件，和節點的文件比。這一段約 36 個樣本（`unwrap_object::<Window>` 16、`realm_document` 8、`Context::Global` 5、`GetCurrentContext` 4、`root_node` 自己 3）。
- 之後 `wrap_node_here` 又讀一次目前的 context，和快取的 boilerplate 的 context 比。
- callback 自己（`info_indexed_trampoline`）42 個樣本，Chromium 的是 3 個：照原始碼的行，最多的是讀指標表那一格（unwrap receiver，兩邊都要）和 inline 進來的 collection 的操作，其次是函式的進出。

Blink 不判斷：wrapper 建在 receiver 的 creation context（`V8SetReturnValue(info, ret, blink_receiver)`）。WebKit（`globalObjectForNode`）和 Gecko（`FindAssociatedGlobal`）照節點的文件，machopo 和它們一樣。

### 第 2 段：成員的 callback 的進出

`info_method_trampoline` 函式開頭和結尾那兩行（存、還原 callee-saved 的暫存器）佔所有 callback 自己的樣本的 6.3%（718 個裡 45 個），分散在所有 suite。之前逐條指令量到 12 條，估把冷的路搬出去能省 8 到 10 條（RFC 0097 的 `measurements.md`，沒做過）。

### 測試

行為不變，由現有的測試守：`dom_js` 的測試、相關目錄的 WPT（`dom/collections`、`dom/nodes`、跨文件的 `adoptNode`、iframe）。第 1 段的 realm 判斷要有「另一個文件的節點第一次從這個 realm 被拿到」的測試（現有的要先確認有、弄壞時會失敗），並跑 mutation test。每段結束跑 `bench.py calls`。

### 分階段

| 段 | 做什麼 | 現在的樣本 | 估能少的 |
| --- | --- | ---: | ---: |
| 1 | indexed getter 的路：realm 的判斷不經過 V8；callback 自己 | 217（整條） | 25–40 |
| 2 | 成員的 callback 進出：冷的路搬出去 | 276（外殼） | 10–20 |
| 3 | overload 的分派 | 27 | 10–15 |
| 4 | 字串快取的回收（`Weak` 的 finalizer 表） | 14 | 8–10 |
| 5 | constructor 的 dictionary（`KeyboardEvent`） | 72 | 10 以內 |

一個樣本約是每個 iteration 0.04 ms。第 3 到 5 段各自不到 0.6 ms，在計時的雜訊裡，只能靠樣本數和指令數判斷；做不做等第 1、2 段量完再決定（決定 1）。

## 缺點

- 整份的效益小：全部做完約 0.3% 到 0.5%，到不了這一層的目標。
- 第 2 段是照編譯器現在怎麼排暫存器在調，toolchain 升級之後可能要重看。
- 每一段都在已經調過幾輪的程式上再動一次，審查的成本不比效益小多少。

## 理由和其他做法

- **不做這份，直接做 DOM 那一類**（各類的表上 +17.9 ms，建元素本身）：效益比較大；這份量到的數字照樣留著。
- **只做第 1、2 段**：找得到的效益的一半以上在這兩段，其餘記在「之後的可能」。
- **五段都做**：多 1 ms 左右，每段都要單獨量、單獨決定留不留。
- 取樣的時候看過、沒有列成一段的：建 wrapper（兩邊做的事相同，machopo 已經比較少）、scavenge 時重設 wrapper（`TracedHandles` 底下 82 對 87，相同）、字串的快取登記（Blink 也照字串的位址登記）。

## 先例

逐項比較在 `details.md`。重點：

- **Blink**：receiver 的型別由 V8 的 signature 檢查，callback 裡 unwrap 時再比一次 tag 的範圍（從指標表那一格順便讀到）；wrapper 的指標在 `ScriptWrappable` 裡，命中是兩次讀、一次寫，`[PerWorldBindings]` 的成員連 world 都不判斷；新的 wrapper 建在 receiver 的 creation context，不看節點的文件；用不到的東西（`ExceptionState`、`ScriptState`、引數個數的檢查）不產生。DOM 核心的成員沒有一個用 Fast API call。
- **WebKit**：型別編在 cell header 的一個 byte 裡（`Node`、`Element`、`Document` 一次比較）；wrapper 是 `Weak`，命中多兩次讀；DFG 把 `firstChild` 這幾個 getter 連同 wrapper 的查找 inline 成機器碼（DOMJIT），其餘走一般的 host call。
- **Gecko**：所有成員共用一個 trampoline，實作的指標在 `JSJitInfo` 裡，JIT 繞過 trampoline 直接呼叫；型別照 `mInterfaceChain[depth]` 比；回傳 wrapper 每次過 read barrier 和 compartment 的比較。

machopo 現在的結構和 Blink 同一種（V8 的 signature、指標表、節點裡的 traced reference、每個 realm 的 boilerplate），所以差距是逐項的小成本，不是結構不同。

## 已決定的事項

2026-12-08（使用者：照建議）：

1. **先只做第 1、2 段**（indexed getter 的路、成員的 callback 的進出）；第 3 到 5 段等這兩段量完再看要不要做。不選五段都做：後三段各不到 0.6 ms，計時量不出來，每段都要單獨量、單獨決定留不留。不選不做、直接轉去 DOM 那一類：第 1 段集中在一個 suite、量得出來，成本低。
2. **第 1 段的 realm 判斷照舊，只是不經過 V8**：目前的 realm 的 window 從 `dom_js` 自己記的地方拿（boilerplate 的快取已經記著它是哪個 context 的），不向 V8 要目前的 global 再 unwrap；判斷的結果和現在相同。不選照 Blink 不看節點的文件、把 wrapper 建在 receiver 的 realm：另一個文件的節點第一次從這個 realm 被拿到時，wrapper 的 prototype 會是這個 realm 的，和 WebKit、Gecko 不同。window 記在哪裡、怎麼保持有效，在第 1 段開始時讀過程式再定；做不到不改行為就回報、不硬做。

## 待決定

1. 第 2 段的做法：第 1 段量完之後，照當時的逐條指令再定。
2. 第 3 到 5 段做不做：第 1、2 段量完之後（決定 1）。

## 之後的可能

- 型別的 tag 改成編譯期的常數（要 `elise` 的 release）。
- 參數的字串：DOM 的字串能直接收 V8 的 one-byte 字串時，`converted_string_arg` 的轉換可以少一趟複製。
- `HTMLElement` 的 constructor 每次建 scope 檢查 `new.target`（RFC 0097 留下的）。
