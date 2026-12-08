# RFC 0173 的進度：binding 那一層剩下的成本

開始日期：2026-12-08。
否決日期：2026-12-08（`README.md` 的決定 3）。branch `0173` 沒有 commit 就放棄了：下面記的改動、`bench.py calls` 多的兩列和 mutation spec 都沒有留在任何 commit 裡。

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 1. indexed getter 的路：realm 的判斷不經過 V8；callback 自己 | 做完、量過，不留 | |
| 2. 成員的 callback 進出：冷的路搬出去 | 看過機器碼：要改 `elise`，不做 | |
| 3 到 5. overload 的分派、字串快取的回收、constructor 的 dictionary | 不做 | |

## 驗收

| 項目 | 怎麼驗證 |
| --- | --- |
| 行為不變 | `dom_js` 的測試、相關目錄的 WPT；另一個文件的節點第一次從這個 realm 被拿到時 wrapper 的 realm（測試和 mutation test） |
| 每一段有量得到的效益才留 | `bench.py calls` 的指令數；TodoMVC-jQuery 取樣的樣本數 |

## 做過的檢查

開始前的取樣（2026-12-08）在 `details.md`。

### 第 1 段：新 wrapper 的 realm 不經過 V8 判斷（2026-12-08，Linux x86_64，Fedora 45）

改動在 `dom_js`（`info_front.rs` 的 `wrap_node_here`、`root_node`、`PendingNode`，`state.rs` 的 boilerplate 的快取，`templates.rs` 的 `new_wrapper_unwrapped`）；沒有動 `unsafe`。做法在 `README.md` 的「第 1 段：indexed getter 的路」。

**量測的工具多兩列**：`bench.py calls` 原本的 `nextSibling (first)`、`list[i] (first)` 在沒有 window 的 realm 裡跑，節點的 wrapper 一律開 scope 建，量不到頁面上走的路。加了 `nextSibling (first in a window)`、`list[i] (first in a window)`：在 window 的 realm 裡拿它自己的文件的節點（`calls_test.py` 多一個測試）。

**每次呼叫的指令數（括號裡是 cycle）**，改之前是同一個工具量 `07752735`：

| 成員 | 之前 | 之後 |
| --- | ---: | ---: |
| `nextSibling (first in a window)` | 1373（295） | 1249（256） |
| `list[i] (first in a window)` | 1748（362） | 1622（340） |
| `nextSibling (first)`（沒有 window 的 realm） | 1905（425） | 1653（359） |
| `list[i] (first)`（沒有 window 的 realm） | 2318（497） | 2093（456） |
| `firstChild` | 128（29） | 131（26） |
| `nodeType` | 101（22） | 112（23） |
| `getAttribute` | 363（63） | 374（66） |
| `list[0]` | 449（86） | 425（82） |

已經有 wrapper 的那幾列沒有走到改的程式；差的 10 條左右是這個工具的空迴圈偶爾多 10 條的雜訊（`docs/benchmarks.md`）。沒有提早跳出的第一版在沒有 window 的 realm 反而多（`nextSibling (first)` 2074、`list[i] (first)` 2527：每個節點白複製一份 boilerplate），所以加了「realm 沒有 window 就不複製」。

**TodoMVC-jQuery 取樣**（5 個 iteration，改之前是當天早上的 `7420e992`）：全部 2144 → 2077 個樣本；`info_indexed_trampoline` 底下 219 → 217。`unwrap_object::<Window>` 16 → 0、`Context::Global` 5 → 0、`v8::machopo::Unwrap` 3 → 0、`GetCurrentContext` 4 → 2；同時 `collection_next` 25 → 33、`finish_node` 11 → 19、`realm_document` 8 → 16、trampoline 自己 8 → 13。拿掉的那幾個 frame 不見了，但整條路的樣本數沒有量得到的變化：照指令數估應該少 10 到 15 個樣本，在一次取樣的雜訊裡（217 個樣本的標準差約 15）。

**mutation test**（`mutants-1.toml`，測試是 `cargo test -p dom_js`）：6 條，抓到 4 條，2 條是等價的。

| 弄壞什麼 | 結果 |
| --- | --- |
| 另一個 realm 的節點也拿這個 realm 的 boilerplate 的複本 | 抓到 |
| 這個 realm 的節點交給完整的 front | 抓到 |
| 文件不是這個 window 的才算這個 realm 的 | 抓到 |
| boilerplate 的那一筆不記 window | 抓到 |
| 節點沒有 realm 的文件時不算這個 realm 的 | 沒抓到，等價：`dom_api::realm_document` 對節點一定有結果（節點都有文件），那個分支走不到 |
| 沒有 window 的 realm 也先複製 boilerplate | 沒抓到，等價：結果相同，只多一份丟掉的複本（上面的指令數量得到） |

**跑過的檢查**：`cargo test -p dom_js`（703 個通過、1 個 ignored 是量測用的）、`python3 scripts/bench/calls/calls_test.py`（12 個通過）、`sanity.py` 的 deps、spans、boundary、unsafe、tests、numerics、docs。

### 第 2 段：看 `nodeType` 的 callback 的機器碼（2026-12-08）

`perf` profile 的測試 binary 裡 `info_method_trampoline<…Node::M<12>>`：進來存 `rbp`、`r15`、`r14`、`r13`、`r12`、`rbx`（再多 push 一格對齊），出去還原。跨呼叫留著的是 info、isolate 的狀態、解出來的節點；會回來的呼叫有兩處：型別的 tag 還沒登記時的登記，和 `marking_active` 成立時 read barrier 的兩個呼叫。結論在 `README.md` 的「第 2 段：成員的 callback 的進出」。
