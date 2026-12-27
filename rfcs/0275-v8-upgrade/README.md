# RFC 0275：V8 升到 16.0，打開它的 sandbox，之後跟著修正走

- 開始日期：2026-12-27
- 狀態：✅ 已完成：2026-12-28
- 細節：`details.md`；進度和驗收：`progress.md`

## 摘要

machopo 的 V8 從 15.2（2026-07-29）升到 16.0 分支上最新的一版，也就是 Chrome 160 的，並且打開了 V8 自己的 sandbox：

- 「V8 內部的東西放在哪裡」這種寫死的數字改成由編譯器檢查，V8 變了就編不過。
- V8 的 fork 自己維護，直接從 Chromium 的分支來。每個月取一次修正，落後時每天的 CI 會失敗。
- `ArrayBuffer` 的記憶體由 `bindings` 裡用 Rust 寫的配置器管。
- Speedometer 升級之後快 2.3%，打開 sandbox 之後分不出差別，記憶體的峰值多 2.9%。

## 動機

開始之前（2026-12-27）：

- **少了五個月的修正**。2026-08-25 到 12-17，Chrome 的公告裡有 175 個 V8 的漏洞（115 個 High）。這是上限：有些出在 15.2 之後才加的程式裡，和我們無關。
- **其中兩個公告說已經有人在利用**，修正我們都沒有：
  - `CVE-2026-85046`：優化過的 `Array.prototype.sort` 弄錯型別，網頁的 script 就碰得到。這個最要緊，V8 自己的回歸測試在 machopo 的頁面裡重現得出來。
  - `CVE-2026-87491`：用來逃出 V8 自己的 sandbox，要先用別的漏洞改得到 V8 的 heap。我們沒有開那個 sandbox，所以它沒有多給攻擊的人什麼（比對過程式碼，沒有實際攻擊過）。
- **我們少一層**：正因為 V8 的 sandbox 沒開，像 `CVE-2026-85046` 這樣的一個漏洞就可能控制整個 renderer，只剩作業系統的 sandbox。
- **沒有東西會提醒**。FFmpeg 和 ANGLE 落後時每天的 CI 會失敗，V8 沒有，所以放了五個月才發現。

目標：

1. 三個平台都用 16.0 分支上最新的 V8，上面的修正都在，測試全過。
2. 之後升級時，V8 內部的配置變了就編不過，不會安靜地讀錯記憶體。
3. V8 落後時每天的 CI 會說。
4. V8 的 heap 被改壞時，攻擊的人碰不到 V8 的 sandbox 以外的記憶體。
5. 知道這兩件事各自讓 Speedometer 變快或變慢多少。

**不在範圍內**：

- V8 的編譯設定、PGO（RFC 0085、0086 決定過）。
- 用 16.0 新增的 API 改寫 `bindings`：只改不改就不能用的。

解決了 `docs/limitations.md` 原本的一條限制：「V8 的 sandbox 在哪個平台都沒開」。

## 設計概要

對寫網頁和用 machopo 的人：新的 JavaScript 語法和內建函式跟著 V8 多出來；User-Agent 裡的 Chrome 版本從 152 變成 160（`site` 的 `CHROME_MAJOR` 跟著 V8 的主版本）。

對開發的人：`cargo build` 照舊下載編好的 V8。V8 落後超過一個月時，每天的 CI 的 `v8-release` 失敗，說落後多久、要做什麼。

## 詳細設計

### 由下往上搬

| 層 | 原本 | 現在 | 做了什麼 |
| --- | --- | --- | --- |
| V8 的 fork | Deno 的 15.2.124.1 加我們的 5 個 commit | Chromium 的 16.0.141.32 加 4 個 commit | 不再經過 Deno 的 fork，它的修改只留 Apple Silicon 要的那一個 |
| Chromium 的 `build` 等 | Deno 改過的 `build`，其他是 Chromium 的 | 全部是 Chromium 的，照 V8 的 `DEPS` | Deno 對 `build` 的修改換成 `rusty_v8` 自己的設定 |
| `rusty_v8` 的 fork | 上游的 152.2.0 加我們的 90 個 commit | 上游的 158.1.0 加 31 個 commit，每個只做一件事 | 15.8 到 16.0 的標頭檔差異（33 個檔案、約 480 行）自己接 |
| machopo | `bindings`、`dom_js` 用 152.2.0 的介面 | 新的介面 | `soundness.md` 的假設逐條對照 16.0 的原始碼 |

開始時 `rusty_v8` 還沒有 16.0 的版本：最新的 158.1.0 用的 V8 停在 2026-11-06，之後的公告又有 81 個 V8 的漏洞，所以最後一小段自己接。上游出了 16.0 以後的版本時，把我們接的那幾個 commit 換成上游的。

介面的變化、上游新加的檢查，和編得過、跑了才碰到的問題在 `details.md` 的「介面的變化」。

### 寫死的內部位置

為了少呼叫 C++，fork 的 Rust 直接讀 V8 物件裡的欄位：wrapper 裡包的是哪個 DOM 物件、字串的字元、callback 的參數。這些位置是照 V8 的標頭檔抄成 Rust 的常數。用兩版的標頭檔編一支小程式比對，**有兩個在 16.0 變了**：

| | 15.2 | 16.0 | 照抄過去會怎樣 |
| --- | --- | --- | --- |
| isolate 裡 `CppHeapPointerTable` 的位置 | 776 | 760 | 每次從 wrapper 拿 DOM 物件都讀錯地方：release 上是 undefined behavior |
| 字串「不是 internalized」的 bit | 第 5 個 | 第 6 個 | 把一般的字串當成 internalized 的，用錯名稱的快取 |

兩個都編得過；只有 debug build 的比對會發現，而且要剛好跑到那裡。

所以 Rust 不再自己抄數字，由 C++ 的編譯器給，或由它核對：

- **V8 公開的標頭檔裡有的**（大部分，包括 `CppHeapPointerTable` 的位置）：寫在 fork 的 `binding.hpp`，值直接取 V8 的常數，`bindgen` 產生 Rust 的，和上游的 `v8__TracedReference_SIZE` 一樣。V8 改了，Rust 的跟著改。
- **只在 V8 內部的標頭檔裡的**（字串的標籤、callback 的參數在第幾格）：`bindgen` 讀不到那些檔案，數字寫在 `binding.hpp`，`binding.cc` 用 `static_assert` 和 V8 的比。V8 改了就編不過。

產生的檔案和編好的 V8 一起放在 release 裡，一個平台一份，所以不會和連結的 V8 對不上。執行時一樣快。debug build 每次讀都和 V8 自己的比，這個照舊留著：數字沒變、但欄位的意思變了的，只有它看得出來。

不改成每次呼叫 V8（最不會錯）：直接讀是 RFC 0097 第 10 條的決定，讀一個字串參數就差約 500 條指令。Blink 也是直接讀，它用 C++ 寫，標頭檔的位置由編譯器代進去，效果和這裡一樣。

`bindings` 的 build script 另外檢查 V8 的 17 段原始碼還是不是我們假設的樣子，16.0 上有 6 段不一樣，兩段是我們自己的 patch，四段重看了論證（`details.md` 的「安全的假設」）。

### 之後怎麼跟

V8 的分支在那一版 Chrome 退役之後就慢慢沒有人補：15.2 最後一個修正是 2026-10-14。所以不能停在一條分支上。

- **平常每個月**：取同一條分支上的修正。介面不變，只是把 V8 的 fork rebase 到 Chromium 那條分支最新的一版（不等 Deno）、submodule 照新的 `DEPS` 換、發 release、換 `rev`。
- **約每 8 週**：Extended Stable 換到下一版 Chrome 時跟著換分支，和 ANGLE 一起。整個過程（接介面、重看安全的假設、三個平台）要再走一遍；步驟寫在 `docs/README.md` 的「升級 V8」，這次的工具和檢查都留著。
- **已經有人在利用的漏洞不等一個月**：看到公告就取。
- **提醒**：每天的 CI 比對 machopo 用的 V8 和 Extended Stable 的分支，落後超過一個月就失敗，和 `angle-release` 同一種做法。

### 打開 V8 的 sandbox

V8 的 sandbox 假設攻擊的人已經能任意改 V8 的 heap，要守的是不讓他碰到 heap 以外的。編 V8 時多一個開關，加上我們自己的三件事：

- **`ArrayBuffer` 的記憶體要放在 sandbox 裡**。以前把 Rust 的 `Vec` 直接交給 V8 當 `ArrayBuffer`，`dom_js` 有 14 處；開了之後這種做法不存在，改成向 V8 要一塊、複製一次進去（`bindings::new_backing_store`）。Blink 的 `fetch` 和 `XMLHttpRequest` 也是收完再複製一次進 `ArrayBuffer`。
- **從 V8 的 heap 讀到的東西不能當真**，而且可能同時被另一個 thread 改（worker 和頁面在同一個 sandbox 裡）。`bindings` 和 fork 的 `unsafe` 逐個看過，只靠 sandbox 外面的東西（isolate、stack、handle、指標的表和它的型別標籤）的不用改，包括 `unwrap_receiver`：改壞的 handle 只拿得到同型別、活著的物件。要改的有四個：
  - **字串**：以前就地借出 V8 的字元當 Rust 的 `&str`，檢查完是 UTF-8 之後字元可能被改掉，那就是 undefined behavior。改成先複製出來，只檢查、只用複製品（`bindings::StringText`；短的放在 stack 上，不配置）。每次呼叫約多 4 個 cycle。Blink 就地讀，它的字串型別不要求內容合法，讀到什麼都不會出錯。
  - **fork 的 `String` 轉成 Rust 的**：上游的寫法先量長度再轉一次，兩次之間字元變了就寫過頭。同樣改成從複製品轉。
  - **context 的 slot**：V8 的 heap 說哪一個 Rust 物件是這個 context 的；改壞之後可以指到已經釋放的。fork 在 isolate 裡記著還活著的，不在裡面的不認。
  - **V8 的 scavenge 丟掉 wrapper 時要清的參照**：從 wrapper 找到 DOM 物件，再找它指著 wrapper 的那一格。以前比「指的物件一樣」，改壞之後可能清到別人的，而那一塊正由另一個 thread 處理。改成比是不是 V8 交來的那一格。
- **配置 `ArrayBuffer` 的方式**：V8 內建的那一個是一把 lock 加一個簡單的配置器，正式使用時要換掉（「已決定的事項」第 7 條）。換成 `bindings` 裡用 Rust 寫的：
  - 在 sandbox 裡保留一大段位址，分成 16 份，每份一把 lock；每條 thread 固定用其中一份，所以 worker 之間不用排隊。
  - 哪裡有空位的帳本放在 sandbox 外面，網頁改不到。找空位、還空位、和旁邊的空位合併都是固定的步數（TLSF 的做法）。
  - 清零在 lock 外面做；從來沒用過的頁本來就是零，不用清。
  - 還回來的先留著給下一次用。超過 64 MB 時開一條 thread，每 4 秒看一次，把這段時間都沒有人用到的還給系統，沒有可以還的就結束；和 PartitionAlloc、WebKit 的 libpas 一樣是定時清理。原本寫的是一超過 64 MB 就還，量了之後改掉：GC 一次放掉的常常比 64 MB 多，下一輪又要重新拿，大塊慢約 3 倍。

DOM 的 heap（`elise`）和 wasm script 的記憶體（wasmtime 的）都在 V8 的 sandbox 外面，和 Blink 的 DOM 一樣，不用搬。

每一種讀法為什麼成立寫在 `crates/bindings/soundness.md` 的「V8 的 heap 不能相信（V8 的 sandbox）」。

### 測試

- V8 層：fork 的 `rusty_v8` 自己的測試；debug 的 V8（帶 `DCHECK`）跑 `bindings`、`dom_js` 的測試，merge 之後在 CI 上跑 GC 的 `matrix`、`fuzz`。
- 常數：故意改錯一個，確認編不過。
- machopo：`cargo test --workspace`；WPT 跑和 JavaScript 引擎有關的目錄；其他由每天的 CI 跑。
- `CVE-2026-85046`：V8 的修正帶著它自己的回歸測試（`regress-crbug-542403045.js`），換之前和換之後各跑一次，看得出差別。`CVE-2026-87491` 的（`regress-543557673.js`）和 V8 其他的 sandbox 測試一起跑。
- V8 的 sandbox：編一份帶 V8 測試用 API（可以從 script 改自己的 heap）的 machopo，跑 V8 自己的 `test/mjsunit/sandbox`，和 `attack/` 的隨機攻擊頁：一邊呼叫 DOM，一邊亂改物件、字串和緩衝區。當掉沒關係，碰到 sandbox 外面才算失敗，V8 的 crash filter 分得出來。用手跑，不放 CI：要多編一份 V8，改到這些 `unsafe` 或換 V8 的分支時才需要（怎麼跑在 `attack/run.py`）。
- 快慢：升級前後用 `bench.py calls` 比 binding 的呼叫（內聯的讀法都在這條路上）。
- **Speedometer 量兩次**（使用者要求，2026-12-27）：升級之後和升級之前比，打開 sandbox 之後和升級之後比，也都和 Chrome 比。用 `bench.py speedometer --against` 兩個版本輪流跑，不拿不同天的數字比。數字記在 RFC 0012 的 `progress.md`。
- 三個平台：fork 的 CI 編三個平台；Windows 和 macOS 的測試在最後一次做完。

### 分階段

1. **兩個 fork 搬到 16.0**（Linux）：常數由編譯器檢查，V8 和 `rusty_v8` 在本機編出 debug 和 release。
2. **machopo 用上它**（Linux）：`soundness.md` 逐條重看，全部的測試，第一次量 Speedometer。
3. **三個平台都編得過**：fork 的 CI 試編一次，不發 release。
4. **每天的 CI 提醒 V8 舊了**，和 `docs/` 的升級步驟。
5. **打開 V8 的 sandbox**，第二次量 Speedometer；發 release，Windows 和 macOS 連同升級的一次測完。

sandbox 的改動不和升級混在一起，出錯或變慢時才分得出是哪一個造成的。整份做完才 merge 回 `main`（「已決定的事項」第 3 條），在 release 之前 machopo 連結本機編的 V8。

## 缺點

- 自己接 15.8 到 16.0 的那一段，以後上游接了要換掉，等於做兩次。
- 約每 8 週要換一次分支；`rusty_v8` 上游 152 之後隔了三個多月才出 158，所以大概每次都要自己接一段。
- 打開 sandbox 的代價：每次呼叫 DOM 多不到 5% 的週期（使用者決定不嚴重就接受，2026-12-27），Speedometer 分不出差別；每個 renderer 多保留約 1 TB 的位址（不是記憶體）。
- `ArrayBuffer` 的配置器是我們自己的，要自己維護。
- 新的 V8 可能帶來新的 bug 或變慢，要靠測試和量測發現。

## 理由和其他做法

- **V8 15.8**（`rusty_v8` 已經接好）：不用自己接介面。但 Chrome 158 已經退役，分支到 2026-12-23 還有修正，沒有人保證下個月還有，很快又要再升。
- **直接用 `rusty_v8` 158.1.0**：最省事，少 81 個公告裡的修正。
- **留在 15.2，只補到分支的最後一版**（15.2.124.45）：被利用的都補得到，介面不變；但 10 月之後的都沒有。當時 machopo 還沒有對外發布的版本，不需要先擋一下再重做。
- **不做**：網頁可以用已經公開的方法攻擊 renderer。

## 先例

- **Chrome**：Stable 每 2 到 3 週換一條 V8 的分支，中間取修正；Extended Stable 約 8 週換一條。V8 和 ANGLE 的分支是同一版 Chromium 的，一起換。
- **Deno**：用 `rusty_v8` 的 release，也就是上游的節奏。
- Firefox 和 Safari 用自己的 JavaScript 引擎，沒有這個問題。

## 已決定的事項

2026-12-27 確認：

1. **升到 V8 16.0（Chrome 160 的分支）**，和 ANGLE 同一條（RFC 0273 第 7 條）。Chrome 160 預計 2027-01-05 進 Stable，之後是 Extended Stable，修正會持續最久。不選 15.8、`rusty_v8` 158.1.0 和只補 15.2：見「理由和其他做法」。
2. **跟 Extended Stable，每個月取一次修正**，落後超過一個月每天的 CI 失敗，已經有人在利用的不等；和 ANGLE 同一套（RFC 0273 第 7 條）。不選 Stable（Chrome）：每 2 到 3 週換一次分支，每次都要重接介面、重看安全的假設。不選跟 `rusty_v8` 的 release（Deno）：最省事，但修正晚，現在最新的一版就少了 81 個。
3. **V8 的 sandbox 也在這份做，等升級做完之後，是最後一段；整份做完才 merge 回 `main`**。升級和打開 sandbox 各量一次 Speedometer。不選兩件事混在一起做：出錯或變慢時分不出是哪一個造成的。不選另外一份 RFC：要的比較本來就跨兩件事。原本定的是升級做完就先 merge，讓修正先到；同一天使用者改成不先 merge，所以到 2026-12-28 為止 `main` 還是 15.2，沒有這些修正。release 也只在最後發一次（使用者決定，同一天）：開 sandbox 要重編整個 V8，先發沒有 sandbox 的一版用不了多久。代價是發 release 之前的 commit 釘的還是舊的 V8，只有本機有新的 V8 時編得過。
4. **`rusty_v8` 的 90 個 commit 整理成一件事一個，再放到新版上**（第 1 段）。90 個加起來動了約 1 萬行，留下的約 4,500 行；照原樣搬有 11 個會衝突，有些是後來已經刪掉的程式，而且約每 8 週換一次分支時都要再來一遍。整理完是 24 個，之後打開 sandbox 和 macOS 的連結又加了 7 個。不選照原樣搬，也不選全部壓成一個（看不出哪段是為了什麼，上游接了其中一項也難單獨拿掉）。舊的頂端打 tag 留著，machopo 之前的 commit 釘的版本照樣拿得到。V8 的 fork 照同樣的做法。
5. **V8 的 fork 自己維護，直接從 Chromium 的分支來，不再以 Deno 的 fork 為底**（2026-12-27，使用者決定）。`build` 也換回 Chromium 原樣的。Deno 在 V8 上的 4 個修改只留 Apple Silicon 的 `mprotect` 那一個；理由在 `details.md` 的「和 Deno 脫鉤」。`rusty_v8` 照舊以上游為底：它的 Rust 介面是上游在維護的，我們用得上。
6. **Turbolev（V8 新的最高一級編譯器）照 V8 16.0 的預設，不開**（2026-12-27）。它在 V8 的 `main` 上從 2026-12-15 起預設開，下一次換分支時就有。不選現在打開：Chrome 160 自己的預設也沒開，只在試；編譯器的錯誤常常就是漏洞，預設關著的功能，修正不一定送回 16.0。不選先量再決定：變快了風險也還在。Chrome for Testing 會套用 Chrome 正在試的設定，所以和它比的數字，它那一側是開著的。
7. **`ArrayBuffer` 的記憶體由自己用 Rust 寫的配置器管**（第 5 段，2026-12-27）。先量了四種（`progress.md` 的「配置 `ArrayBuffer`」）：原型和沒開 sandbox 時差不多快。不選 V8 內建的（Node、Cloudflare 的 workerd）：大塊慢約 5 倍，8 個 worker 同時用時慢 10 倍以上，它自己的註解也說正式使用要換掉。不選 PartitionAlloc（Chrome、Electron）：有人維護，但大塊只比內建的好一點，還要三個平台都編得過。WebKit 也用自己的配置器。

## 待決定

無。

## 之後的可能

- 短的字串改成 external（RFC 0097 第 7 條）：要 V8 的 sandbox 才做得到，現在打開了，可以重新看。
- V8 的 fork 照 `taffy` 的做法，把修改留成 `patches/` 底下的檔案。
