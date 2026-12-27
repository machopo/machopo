# 文件怎麼維護

這份說明每份文件放什麼、什麼時候改，以及一份 RFC 做完時要怎麼更新。原則只有一條：**每件事只寫在一個地方，其他地方指過去**，這樣改的時候只要改一處，不會有兩份互相矛盾的說明。

## 每份文件放什麼

| 文件 | 放什麼 | 不放什麼 |
| --- | --- | --- |
| `docs/architecture.md` | 目前的架構：process 和 thread、rendering pipeline、各個 crate 和對應的 Chromium 元件、第三方 crate 的選型和理由、刻意和 Chromium 不同的地方 | 設計的來龍去脈（寫在 RFC）、API（寫在 crate 的 README） |
| `docs/limitations.md` | **目前仍然成立**的已知限制，依領域分組 | 已經解決的、當時發生了什麼 |
| `docs/render-gaps.md` | raster 用的函式庫（Vello）缺的、做得不一樣的每一項：上游的狀態、machopo 補在哪個函式、哪個測試在上游補上時會失敗、什麼時候可以拿掉；補的註解和「上游還缺」的測試的規則。只放目前仍然成立的 | 使用者看得到的結果以外的限制（`docs/limitations.md`，每項一句、指過來）、當時怎麼查到的（RFC） |
| `docs/testing.md` | 測試的種類和跑法、寫測試時避開不穩定、CI、快取和增量的交叉檢查、mutation test 的做法、工具和跑法、測試和建置用的環境變數 | 某次工作的測試結果和數字、守不住的地方（`docs/test-gaps.md`）、效能的量測（`docs/benchmarks.md`） |
| `docs/test-gaps.md` | **測試守不住的地方**：只靠審查、只做過手動確認、缺少的工具、還沒補的測試空缺、沒有計數守著的優化（各附之後怎麼處理），等價的 mutation。只放目前仍然成立的 | 解決了的、某次工作當時發生了什麼 |
| `docs/benchmarks.md` | 效能的量測：benchmark 工具（`bench.py`）的用法、雜訊、怎麼讀數字、比較兩個版本 | 某次量到的數字（寫在那份 RFC 的 `progress.md`） |
| `docs/hot-paths.md` | 熱路徑：renderer 和 Browser、Viz、network service 之間常走的每一條路（子資源、畫面、輸入事件、renderer 之間的訊息、renderer 停下來等 Browser 的每一個地方）送幾則訊息、經過哪幾條 thread、大的內容複製幾次、會不會同步等，Chromium 怎麼走同一條路，哪個測試數著 | 吞吐量和時間（`docs/benchmarks.md` 的工具，數字在 RFC 的 `progress.md`）、架構的其他部分（`docs/architecture.md`） |
| `docs/performance-gaps.md` | 和 Chrome 的效能差在哪：最近一次分析的快照（日期、量法、各類工作多花多少、最熱的函式、對應的 blink_perf 頁）和可以開 RFC 的方向。重量時整份照新的結果改寫；某個方向做完時重量、改寫那一節 | 每次量測的紀錄（寫在 Speedometer 量測工具那份 RFC 的 `progress.md`）、怎麼量（`docs/benchmarks.md`） |
| `rfcs/` 底下的 RFC（每份一個資料夾，範本是 `rfcs/0000-template/`） | 一個功能或一個要先比較選項的設計：目標、比較過的做法和理由、架構、已決定的事項。`README.md` 是 RFC 本身，`details.md` 放細節，開始實作之後加上 `progress.md`。流程、狀態和索引見 `rfcs/README.md` | `README.md` 和 `details.md` 不放進度和測試結果 |
| RFC 的 `progress.md` | 實作的進度：每一步的狀態、驗收（測了什麼、怎麼驗證）、做過的檢查（mutation test、手動確認、找到的 bug、不穩定的測試）、測試數字 | 設計理由、目前仍然成立的限制（寫在 `docs/limitations.md`） |
| `rfcs/pre-rfcs/` | MVP 時期的規劃、各階段的設計和進度。2026-10-04 起凍結，不再更新內容（見它的 README）；它的路徑和測試指令是當時的樣子，`sanity.py docs` 不檢查，只剩壞掉的章節引用要修 | 任何新的東西 |
| `crates/*/README.md` | 那個 crate 的 API、使用規則、怎麼修改、測試怎麼跑；各子系統怎麼運作也寫在這裡。`crates/shell/README.md` 另外放視窗裡的鍵盤和滑鼠操作 | 進度 |
| `crates/bindings/soundness.md` | `bindings` 的安全論證（DOM 的 GC 的在 elise 的 `docs/`，process 的 sandbox 的在 sunaba 的 `docs/`）：假設、不變式、找到的漏洞、mutation test、人工審查清單 | API 教學 |
| `crates/ipc/soundness.md` | `ipc` 的安全論證：要保證的性質、信任誰、對 kernel 的假設（每個平台）、不變式、每一處 `unsafe`、修改時要審查什麼 | API 和各部分怎麼運作（在它的 README） |
| `crates/viz_platform/soundness.md` | `viz_platform` 的安全論證：平台視窗 handle 生命週期、OS 合成器／VSync FFI 邊界、不變式與修改審查清單 | API 和各部分怎麼運作（在它的 README） |
| `crates/media_ffmpeg/soundness.md` | `media_ffmpeg` 的安全論證：相信 FFmpeg 什麼、我們守什麼、每一處 `unsafe`、升級 FFmpeg 時要重看的 | API 和用法（在它的 README） |
| `crates/media_platform/soundness.md` | `media_platform` 的安全論證：相信系統的解碼器什麼、我們守什麼、每一處 `unsafe`、系統換版本時要重看的 | API 和用法（在它的 README） |
| `crates/gl_angle/soundness.md` | `gl_angle` 的安全論證：相信 ANGLE 什麼、我們守什麼、每一處 `unsafe`、加函式和升級 ANGLE 時要重看的 | API 和用法（在它的 README） |
| `../third_party/*/README.machopo.md` | 放在 machopo 旁邊、各自是 git repo 的第三方專案裡，上游的 fork（`machopo` 分支；`../third_party/wpt` 是上游本身、不改，沒有這個檔，見 `tests/wpt/README.md`）：上游和分支的起點、為什麼 fork、本地的修改（`machopo` 分支上的 commit；taffy 和 vello 的另外標明上游的狀態，每個也是 machopo 的 `patches/<名稱>/` 底下的 patch）、怎麼更新。用英文 | 設計理由（寫在對應的 RFC） |
| repo 根目錄的 `README.md` | 入口，英文：這是什麼、從哪幾份文件讀起、怎麼 build 和跑、常用的測試指令、依賴和 fork 從哪來、怎麼改、哪些部分用哪一種授權（條文在 `LICENSE-MIT`、`LICENSE-APACHE`） | 設計、細節（寫在各自的文件） |
| repo 根目錄的 `CONTRIBUTING.md` | 給外面的人，英文：歡迎開 issue、目前還不開放所有人開 PR，回報要附什麼，安全問題怎麼私下回報 | 怎麼 build、怎麼跑測試（在 `README.md` 和 `docs/testing.md`） |
| repo 根目錄的 `CODE_OF_CONDUCT.md` | 行為準則，英文：從 Contributor Covenant 3.0 改的，行為的條目照原文，怎麼檢舉、怎麼處理、適用哪裡是我們寫的 | 怎麼回報 bug（在 `CONTRIBUTING.md`） |
| repo 根目錄的 `CLAUDE.md`、`AGENTS.md` | 給 AI 助手的常駐核心約定（先讀導覽、怎麼做決定、不要做的事、程式碼紅線）；`AGENTS.md` 直接引入 `CLAUDE.md` 供支援它的工具共用，不另存副本。在 repo 裡，`sanity.py docs` 也檢查它 | 設計、進度、特定任務的長篇操作手冊（寫在 `.claude/skills/` 或它指向的文件裡） |
| `.claude/skills/*/SKILL.md`、`.agents/skills.json` | 按任務載入的操作手冊與檢查清單（測試、RFC 流程、soundness、第三方 fork、效能基準、新增 Web 平台功能）；`.agents/skills.json` 指向 `.claude/skills` 讓不同 AI 工具共用同一份。`sanity.py docs` 同樣檢查其中的路徑與章節引用 | 重複抄寫 `docs/` 或 `soundness.md` 的正文（只寫觸發條件與步驟、指向唯一來源） |
| `tests/*/README.md`、`resources/*/README.md` | 測試和資源的格式、來源、固定的 commit、license、怎麼更新 | 結果統計以外的進度 |
| `machopo --help`、`scripts/*.py -h` | 命令列選項和會影響程式的環境變數。**這是唯一的來源**，文件只寫「見 `--help`」 | |

其他規則：
- **測試數字只寫在 RFC 的 `progress.md`**（例如「3267 個通過」），其他文件寫「結果見那份 RFC 的 `progress.md`」。例外是 `tests/wpt/README.md` 記錄挑選測試時的數字（匯入時的紀錄，不是目前的結果），以及凍結的 `rfcs/pre-rfcs/` 裡的進度。
- **日期寫絕對日期**（2026-09-30），不寫「上週」「最近」。
- **RFC 的引用只放在 `rfcs/`**：`rfcs/` 以外的檔案（`docs/`、crate 的 README、程式碼和註解、`tests/`、`resources/`、`scripts/`）只寫現在的行為和它的理由，不寫是哪一份 RFC 做的、哪一份會做：不寫 RFC 的編號、`rfcs/` 底下的路徑、某份 RFC 的第幾條或第幾段，也不寫 MVP 時期的文件和階段代號。
  - 帶著理由的，把理由用一兩句寫在原處；理由太長的寫結論，細節留在 RFC。
  - 之後才做的事寫「之後」，不寫哪一份 RFC 會做；只是來歷（哪次工作加的）就不寫。
  - 反方向由 RFC 指過去：RFC 的「動機」列出它要解決的 `docs/limitations.md` 裡的限制，寫出它改到的檔案和模組；做完時刪掉那一條限制，不必在其他文件裡找它的編號。要找某個檔案的來歷，在 `rfcs/` 裡 grep 它的路徑，或看 `git log`。
  - 例外是講流程和導覽的這份、`CLAUDE.md`、`AGENTS.md`、`.claude/skills/machopo-rfc-workflow/SKILL.md` 和根目錄的 `README.md`：可以寫 `rfcs/`、`rfcs/README.md`、`rfcs/0000-template/`、`rfcs/pre-rfcs/` 這幾個不會過時的路徑。
  - 為什麼：RFC 會延後、拆開、改範圍，做完時也會改寫，指向它的引用和預告就跟著過時，要一處處找出來改；MVP 時期沒排的預告也是到改了範圍、到里程碑才一起發現過時。現況文件寫的是現在，來歷對讀的人沒有用。
- **程式碼的註解也不引用 `docs/` 的文件**，要解釋的直接寫在註解裡；文件可以引用程式碼。
- **沿用每份文件原本的語言**：`docs/`、`rfcs/` 和 crate 的 README 用中文，根目錄的 `README.md`（repo 的入口）和 `tests/` 底下的 README 用英文。
- **機械式的規則有腳本檢查**：`python scripts/sanity.py docs` 檢查日期的寫法、測試數字的位置、`rfcs/` 以外有沒有引用 RFC 和 MVP 的文件與階段、程式碼註解有沒有引用 `docs/`，以及文件裡寫的路徑、`cargo test` 指令（`--test it <模組>::` 的模組也檢查）和「見『某一節』」是否存在；已完成的 RFC 和 `rfcs/pre-rfcs/` 的路徑和測試指令記的是當時的樣子，不檢查。它只能確定這些名字存在；寫的行為對不對，還是要讀。

## 做到一半、有設計改變時

實作常常和規劃不同。發現時就更新 RFC，不要等到做完：
- **改原本的段落，不要在後面追加一段新的**。追加會讓舊的規劃文字和新的做法同時存在、互相矛盾。
- **留下理由**：寫出原本打算怎麼做、為什麼改掉。例如「原本打算用第三方函式庫內建的空白摺疊，但它會在每個 span 的頭尾各自 trim，所以改成自己處理」。以後有人想改回去時，才知道那條路試過了。
- **找到的 bug 或反例**，連同是哪個測試抓到的，寫進對應的設計段落。

## 完成一步時

RFC 的「分階段」裡的一步（或再細分的一段）做完時。那份 RFC 的 `progress.md`：
1. 步驟的狀態。
2. 驗收加上新的項目：「測了什麼」和「怎麼驗證」（可以直接執行的指令）。
3. 「做過的檢查」加上 mutation test 的結果：弄壞了什麼、哪個測試失敗了。如果有沒抓到的，也要寫，並說明原因。沒抓到、又補不了測試的（不是等價的），加進 `docs/test-gaps.md` 的「測試守不住的地方」，寫明為什麼測不到、現在靠什麼守住、之後怎麼處理；等價的加進那份文件最後的「等價、不用處理的 mutation」。新增只靠手動確認或只靠審查的東西時也一樣。

`docs/` 底下的現況文件：

4. `docs/limitations.md`：新的限制加進去；**被這一步解決的舊限制刪掉**。`docs/test-gaps.md` 的「測試守不住的地方」裡被這一步解決的項目（補了測試、加了工具）也刪掉。新增或拿掉 crate、thread 時更新 `docs/architecture.md`。
5. **在視窗裡看得到新的行為**：在 `about:demo`（`resources/demo.html`，視窗預設開的頁面）加上示範這一步的東西，例如「Busy for 3 seconds」按鈕（點了之後 script 忙等 3 秒，期間照樣能捲）。頁面維持英文，新增的地方標明它示範什麼。然後把「在視窗裡做什麼、應該看到什麼」寫成情境，或補進現有的一份（`tests/scenarios/`，格式見它的 README）：`python3 scripts/test.py scenarios` 在沒有平台視窗的瀏覽器視窗裡跑它（`cargo test --workspace` 跳過情境：寫了或改了情境時用 `python3 scripts/test.py scenarios <名稱>` 跑那幾份，CI 每天跑全部）。純重構、畫面上看不出差別時，現有的情境就是回歸檢查。
   - **動到視窗那一層時**（`.claude/skills/machopo-testing/SKILL.md` 列出的檔案）再跑 `python3 scripts/test.py scenarios --window`：同樣的情境在真的視窗（winit、wgpu）裡跑；看 `target/automation-results/` 的截圖，結果和日期記進 `progress.md` 的「做過的檢查」。
   - **人開視窗確認**只在情境做不到的地方：輸入法、剪貼簿、游標的樣子、外觀和「順不順」（`docs/test-gaps.md` 的「只做過手動確認」），或使用者要求時。

其他文件裡寫到這次改動的地方，當下就改，不要留到最後：

6. **找出寫到它的地方**：這次改名、搬家或改了行為的型別、函式、訊息、檔案、測試和指令，用 grep 在所有文件裡找一遍（例如 `grep -rn "browser::loader" README.md docs rfcs crates tests resources ../third_party/*/README.machopo.md`），包括其他 RFC、crate 的 README、`machopo --help` 和程式碼註解。只改描述已經不對的句子；`rfcs/pre-rfcs/` 是凍結的，已完成的 RFC 基本上也不再更新（`rfcs/README.md` 的「流程」第 6 步），都不用改，除非 `sanity.py docs` 抓到壞掉的引用（它不檢查這些文件裡的路徑和測試指令），或有特殊要求。
7. **跑 `python scripts/sanity.py docs`**。

## 一份 RFC 做完時

依序做：

1. **驗證**：在 `rust-toolchain.toml` 釘住的 toolchain 上跑 build、fmt、clippy、`cargo test --workspace`；`wdspec`、`reftest`、`scenarios`、`matrix`、`fuzz` 由每天的 CI 跑，WPT 只跑改動相關的目錄、整套的由每天的全量量測跑（`docs/testing.md` 的「CI」），動到 GC 的 RFC 在 merge 之後手動開始一次 `matrix`、`fuzz`、看它們的結果，不在開發機上跑；動到 GC 或 `ComputedStyle` 時也跑 `python scripts/sanity.py unsafe`，動到 crate 的依賴或 V8 的程式時跑 `deps`。記下日期和平台。
2. **`progress.md`**：開頭寫上完成的日期和平台；把各步驟的段落**併成一段**：一份驗收表（依領域分組）、一份濃縮的「做過的檢查」。mutation test 的結果都記在這裡之後，**刪掉資料夾裡的 mutation spec**（`test.py mutate` 的 TOML）：它綁著當時的原文，之後的程式套不上，要看的話在 git 的歷史裡。
3. **RFC 改寫成完成時的樣子**（`rfcs/README.md` 的「流程」第 6 步）：狀態改成「已完成」；每一節直接描述最後的設計，把進行中追加的內容併進正文，拿掉已經不成立的中間狀態；保留設計決定的理由和踩過的坑；驗收結果指向 `progress.md`，限制寫在 `docs/limitations.md`。
4. **`docs/` 的現況文件**：
   - `docs/limitations.md`、`docs/test-gaps.md` 的「測試守不住的地方」：逐項確認還成立，已經解決的刪掉（這份 RFC 要解決哪些，看它的「動機」；其他文件不寫 RFC 的編號，不用 grep 編號），「之後怎麼處理」寫到的時機已經到了的，排進下一份 RFC 或改寫；
   - `docs/architecture.md`：新的 crate、thread，過時的說明。
5. **跟著程式改變的文件**：
   - crate 的 README（API、規則、測試清單）；
   - `crates/shell/README.md` 的「鍵盤和滑鼠」（改了快捷鍵或 input 的分配時）；
   - `soundness.md`（新的 `unsafe` 的論證、新的 mutation test、新的假設）；
   - `tests/*/README.md`（新匯入的測試、固定的 commit）；
   - `machopo --help` 和 `docs/testing.md` 的「測試和建置用的環境變數」（`machopo` 的單元測試會檢查 help 裡有沒有每個選項和變數）。
6. **檢查一致性，範圍是這份 RFC 改過的東西**，不必讀全部的文件：
   - 跑 `python scripts/sanity.py docs`；
   - 用 `git diff --stat <開始實作前的 commit>..HEAD` 和 `git log` 列出改過的檔案和名稱，只核對寫到它們的段落（可以交給一個唯讀的 agent 做），重點是行為的描述、數字和範圍；
   - 每一步都照「完成一步時」的第 6 步改過的話，這一步應該只剩少數幾處。
7. **merge 回 `main`**：上面都做完、經過審核之後，才把那份 RFC 的 branch merge 回 `main`，一律 fast-forward（branch 和 merge 的規則見 `rfcs/README.md` 的「流程」；之前做完的階段可以先 merge，見那裡的「階段的 merge」）。
8. **`cargo clean`**：清掉這份 RFC 的重編和 mutation test 在 `target/` 留下的舊輸出（`docs/testing.md` 的「工具和跑法」）。

## 其他會牽動文件的變更

- **調整 Rust 版本**：`rust-toolchain.toml` 和 workspace 的 `rust-version` 一起調；elise 和 sunaba 釘著同樣的版本，一起調（elise 的 compile-fail 預期輸出用 `TRYBUILD=overwrite` 重新產生，並檢查 diff；兩者各自的 `rust-toolchain.toml` 和 `rust-version` 也一起調，push、等它們的 CI；之後照下面改 elise 或 sunaba 的那一條各發一版）。釘住 toolchain，測的就是 `rust-version` 宣稱支援的版本（只寫 `rust-version`、實際用 rustup 預設的 nightly 編，最低版本就從來沒驗證過）；compile-fail 的預期輸出要確認每個檔案的錯誤種類和位置沒變，只有措辭和排版不同。
- **升級 V8**（`v8` crate，我們的 rusty_v8 的 fork 編好的 release；V8 本身也是我們的 fork）：跟著 Chrome 的 Extended Stable 的分支，每個月取一次修正，約每 8 週換一條分支。連結的那一版落後超過一個月時，每天的 CI 的 `v8-release` 會失敗，到換過去為止（自己查：`python3 scripts/ci.py v8 --check`，沒落後那麼久的也會列出來）。已經有人在利用的漏洞不等一個月。
  1. `python3 scripts/ci.py fork rusty_v8` 拉下 fork（連同所有 submodule）並讓 machopo 改用這份 checkout，照兩個 fork 的 `README.machopo.md` 的「Updating」把 V8 的和 rusty_v8 的 `machopo` 分支移過去。V8 的 checkout 沒有歷史，先補到兩條分支分開之前（`git fetch --shallow-since=<日期>`，從 Chromium 的和從我們的都要），不然推不上去。
  2. `python3 scripts/ci.py v8` 在本機編 debug 和 release，設 `RUSTY_V8_ARCHIVE` 跑 `cargo test --workspace`；再用 debug 的（`V8_FORCE_DEBUG=1`，自己的 target 目錄）跑 `bindings` 和 `dom_js`：V8 的 `DCHECK` 只在這裡有。
  3. 照 `crates/bindings/soundness.md` 的「需要人工審查的地方」重新確認假設。
  4. V8 新用到的系統呼叫 renderer 的 sandbox 不一定准，碰到的 process 會結束。測試只看得到走到的，所以比兩版函式庫匯入的 libc 函式（`nm -u`），和 V8 的原始碼裡直接下的 `syscall()`；要放行的照 Chromium 的 `sandbox/linux` 限參數。
  5. 換了分支時：`crates/site/src/user_agent.rs` 的 Chrome 版本跟著換（V8 16.0 就是 160，測試會檢查）；`scripts/bench/common.py` 的 Chrome for Testing 也換成那一版，跑 `python3 scripts/test.py cdp`；再把 machopo 和它的 renderer 給 V8 的 flag 逐項比（兩邊都帶 `--print-flag-values`），改 `crates/bindings/src/platform.rs` 的 `CHROME_FLAGS`：Chrome for Testing 會套用 Chrome 正在試的設定，加上 `--disable-field-trial-config` 才是 Chrome 的預設。
  6. 用 `python3 scripts/bench.py calls` 和換之前的比。
  7. 先推 V8 的 fork，再推 rusty_v8 的，推 release 的 tag，等它的 workflow 做出精簡 commit，把 `Cargo.toml` 的 `v8` 的 `version` 和 `rev` 換過去，`python3 scripts/ci.py fork --off rusty_v8` 之後讓 `Cargo.lock` 跟著更新。三個平台都要過：fork 的 CI 只編函式庫、不連結成執行檔，少連結了什麼要到這裡才看得到。
  8. `python3 scripts/licenses.py v8` 重讀它的授權（`resources/licenses/README.md`）；找不到檔案的，先看函式庫裡還有沒有它，再改 `licenses.py` 的 `V8_PARTS`。沒有重讀，給人下載的 machopo 會打包失敗。
- **更新 rusty_v8、taffy、vello 或 wasmtime 的 fork**：`python3 scripts/ci.py fork <名稱>` 把 fork 完整地 clone 到 `../third_party` 底下，並在 repo 上一層的 `.cargo/config.toml` 用 `[patch]` 讓 machopo 改用這份 checkout（這段期間 `Cargo.lock` 的變動不 commit）。在 `machopo` 分支 commit 並 push，在同一次改動裡把 `Cargo.toml` 裡那個 fork 的每個依賴的 `rev` 換成那個 commit（只改 `README.machopo.md` 的也一樣），`python3 scripts/ci.py fork --off <名稱>` 拿掉 patch 後讓 `Cargo.lock` 跟著更新。taffy 和 vello 用 `python3 scripts/ci.py patches <名稱>` 重新匯出 `patches/<名稱>/`（rebase 到上游的新 commit 時連同 `third_party.toml` 的 `upstream_rev`）。先 push fork 再 push machopo：Cargo 只拿得到 push 過的 commit，`ci.py patches --check` 也檢查 patch 和 `rev` 一致。fork 的 `README.machopo.md` 的「Local modifications」跟著改，連同上游的狀態。
- **rusty_v8 的 fork**：machopo 釘的不是 `machopo` 分支的 commit，而是 fork 的 CI 用它做出的精簡 commit（`machopo-crate` 分支：不含 V8 和 Chromium 的 submodule，帶 `bindings` 讀的幾個 V8 標頭和 prebuilt 的 release tag），所以上一條的 `rev` 換成精簡 commit。只改了 prebuilt 不含的東西（`.rs`、`.md`、`.github/` 的 CI 設定、`machopo/`）時不用發新的 release：push `machopo` 分支後在 fork 的 Actions 手動跑 `machopo-crate.yml`（那個 commit 和上一個 release 的 tag；改到 prebuilt 裡的東西它會拒絕，人確認過編出來的 V8 不變時，例如 `Cargo.toml` 只多了 `links`，在 `prebuilt-unchanged` 寫理由）。動到 C++、`Cargo.toml` 或 `v8` submodule 時照「升級 V8」發新的 release；release 之前在 `ci.py fork rusty_v8` 的 checkout 上開發，設 `RUSTY_V8_ARCHIVE` 連結本機編的 V8。
- **升級 FFmpeg**（`media_ffmpeg` 連結的，我們的 fork `grempreg` 編好的 release）：同一系列出了新的修正版時，每天的 CI 的 `ffmpeg-release` 會失敗，到換過去為止（自己查：`python3 scripts/ci.py ffmpeg --check`）。
  1. 在 fork 照它的 `README.machopo.md` 寫的步驟（升級和發 release 各一段）把 `machopo` 分支移到新版、推 `machopo-v<版本>-<n>` 的 tag，等它的 CI 做好 release。
  2. 在 machopo 跑 `python3 scripts/ci.py ffmpeg <tag>`：下載整個 release、算雜湊、改寫 `crates/media_ffmpeg/grempreg.txt`，不手改。
  3. 照 `crates/media_ffmpeg/soundness.md` 的「升級時」重看假設，連同它寫的版本；換了系列（9.1 → 9.2）時 `docs/architecture.md` 的版本也改。
  4. 跑 `cargo test -p media_ffmpeg`、`cargo test -p shell --test it renderer_sandbox` 和 `python3 scripts/test.py media_ffmpeg fuzz`，三個平台都要過。
- **升級 ANGLE**（`gl_angle` 連結的，我們的 fork `mangle` 編好的 release）：跟著 Chrome 的 Extended Stable 的分支，每個月取一次修正，約每 8 週換一條分支。連結的那一版落後超過一個月時，每天的 CI 的 `angle-release` 會失敗，到換過去為止（自己查：`python3 scripts/ci.py angle --check`，沒落後那麼久的也會列出來）。已經有人在利用的漏洞不等一個月。
  1. 在 fork 照它的 `README.machopo.md` 的步驟把 `machopo` 分支移過去、推 `machopo-v<分支的號碼>-<n>` 的 tag，等它的 CI 做好 release。
  2. 在 machopo 跑 `python3 scripts/ci.py angle <tag>`，改寫 `crates/gl_angle/mangle.txt`，不手改。
  3. 照 `crates/gl_angle/soundness.md` 的「升級時」重看假設，連同它寫的分支；換了分支時 `docs/architecture.md` 的也改。
  4. 跑 `cargo test -p gl_angle`，三個平台都要過。
- **改 elise 或 sunaba**（DOM 的 GC、process 的 sandbox 的機制；machopo 用它們在 crates.io 的 release，`Cargo.lock` 釘住）：在它們的 repo（https://github.com/wusyong/elise、https://github.com/wusyong/sunaba）改，push、等它的 CI 通過。發布之前要在 machopo 裡試，在 machopo 上一層的 `.cargo/config.toml` 用 `[patch.crates-io]` 指向旁邊的 checkout，路徑從那一層算（elise 是兩個：`elise = { path = "third_party/elise/crates/elise" }` 和 `elise-derive = { path = "third_party/elise/crates/elise-derive" }`；sunaba 是 `sunaba = { path = "third_party/sunaba" }`）；它作用到那一層的每個 machopo 的 checkout 和 wasmtime 的 fork，`Cargo.lock` 跟著變，不 commit。發一版：相容的改動升第三位（0.1.0 → 0.1.1），不相容的升第二位（0.1 → 0.2，workspace 的 `Cargo.toml` 一起改；elise 的連同 wasmtime 的 fork 裡 wasmtime 這個 crate 的 Cargo.toml，fork 多一個 commit、照上面更新 fork 的那一條換 `rev`）；elise 先發 `elise-derive` 再發 `elise`，版本一樣。然後拿掉 patch、`cargo update -p <名稱>`，`Cargo.lock` 和用到新版的 machopo 的改動在同一次改動裡 commit。machopo 只 commit 發布了的版本，CI 照 `Cargo.lock` 拿。發布由人做。
- **換 WPT 的 commit、加跑 WPT 的測試**：照 `tests/wpt/README.md` 的「Updating」做（commit 在 `third_party.toml`），並更新那裡的 commit 和數字。
- **新增或拿掉 crate、thread，改了 crate 之間的分工**：更新 `docs/architecture.md`。
- **新增環境變數或命令列選項**：寫進 `machopo --help`（會影響 `machopo` 的），或 `docs/testing.md` 的「測試和建置用的環境變數」（只在測試或編譯時用的）。
