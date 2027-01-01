# machopo 的工作約定

給在這個 repo 工作的 AI 助手（和新的合作者）。machopo 是照 Chromium 架構切分的 Rust 瀏覽器；做什麼、做到哪裡、怎麼設計的，都在下面的文件裡，這份只寫每次對話都要守的核心約定，特定任務的操作手冊放在 `.claude/skills/`（透過 `.agents/skills.json` 同時供 Antigravity 載入）。

**回覆一律用繁體中文**，技術性的內容也一樣。

## 先讀

核心文件：
- `README.md`：怎麼 build、怎麼跑，第三方專案放在哪裡。
- `docs/architecture.md`：目前的架構（process 和 thread、pipeline、crate、和 Chromium 刻意不同的地方）。
- `docs/limitations.md`：**目前仍然成立的已知限制**；`docs/testing.md`：測試的種類和跑法；`docs/test-gaps.md`：測試守不住的地方；`docs/benchmarks.md`：效能的量測。
- `rfcs/README.md` 和各份 RFC：MVP 之後的功能和設計；正在做的 RFC 的進度在它的 `progress.md`。`rfcs/pre-rfcs/` 已凍結，只讀不改。
- `docs/README.md`：每份文件放什麼、怎麼更新。**改文件前一定要讀**。
- 各 crate 的 `README.md`：API、使用規則、怎麼新增東西。

任務專屬 Skills（遇到對應任務時務必先載入對應的 `SKILL.md`）：
- **寫／跑測試、WPT、情境、mutation test** → `.claude/skills/machopo-testing/SKILL.md`
- **改 RFC、分階段實作、收尾、更新 `docs/`** → `.claude/skills/machopo-rfc-workflow/SKILL.md`
- **動到 `bindings`/`ipc`/`viz_platform`/`media_ffmpeg`/`media_platform`/`gl_angle`/`allocator` 的 `unsafe`、GC、sandbox（`elise`/`sunaba`）** → `.claude/skills/machopo-soundness/SKILL.md`
- **改 `../third_party/` fork、`third_party.toml`、`elise`/`sunaba`、toolchain** → `.claude/skills/machopo-third-party/SKILL.md`
- **新增 DOM API、CSS、繪圖功能、快取／增量、event loop、process 邊界** → `.claude/skills/machopo-web-platform/SKILL.md`
- **效能基準測試，或改動 renderer 啟動、`MACHOPO_TRACE`、`base::census`、CDP** → `.claude/skills/machopo-benchmarks/SKILL.md`

## 怎麼做決定

- **大的實作選擇，先列選項和建議，確認之後再做**，不要自己選了就做。附上優缺比較、效能與成本考量，並對照 Chromium 怎麼做（和 Chromium 無關、對照沒有意義時才省略）。
- **大的工作分段做**（RFC 的「分階段」），每段開始前只列那一段要決定的事，不要一次丟出全部。定下來的事寫進對應 RFC 的「已決定的事項」（日期、選了什麼、不選什麼、為什麼）。
- **RFC 的編號和路徑只寫在 `rfcs/` 裡**：其他文件、程式碼、測試的清單和頁面只寫現在的行為和理由，不寫是哪一份 RFC 做的、哪一份會做，也不寫 MVP 時期的文件和階段代號（`docs/README.md` 的「每份文件放什麼」；`sanity.py docs` 檢查）。
- 新的功能先寫 RFC 草稿，設計決定經過確認才開始做（`rfcs/README.md` 的「流程」）。

## 不要做的事

- **不要 commit 或 push**，除非被要求；由人審核之後自己 commit。
- **commit message 不要加 `Co-Authored-By`**（或其他署名 AI 的 trailer，例如 `Claude-Session`）：只寫改了什麼、為什麼。
- **RFC 的實作不要做在 `main` 上**：在以編號命名的 branch（例如 `0013`）上做，審核通過且等人要求時才 fast-forward merge 回 `main`（流程見 `.claude/skills/machopo-rfc-workflow/SKILL.md`）。
- **不要對上游開 issue、PR 或留言**（rusty_v8、taffy、vello、web-platform-tests、html5ever……）：要回報的事先在本地寫好草稿給人審核。
- **Speedometer（`bench.py speedometer`）平常不量，只在使用者要求時跑**（見 `.claude/skills/machopo-benchmarks/SKILL.md`）。
- 這個目錄可能有別人的未提交變更：開始前看 `git status`，不是你改的不要動、不要還原。

## 測試

- 新的行為都要有測試並跑 **mutation test**；完成一段工作前跑改到的 crate 的測試和 `scripts/sanity.py`，整個階段做完再跑一次 `cargo test --workspace`、`cargo fmt --check` 和 clippy；reftest / scenarios / wdspec / matrix / fuzz 由 CI 跑；WPT 不在 CI 上，改動相關的 WPT 目錄自己在本機跑（整套的由每天的全量量測跑，只看覆蓋率）。
- 完整規則、視窗層與各類測試觸發條件見 `.claude/skills/machopo-testing/SKILL.md` 與 `docs/testing.md`。

## 程式碼

- 和周圍的程式碼保持一致：命名、註解的密度和寫法。程式碼和註解用英文；註解解釋「為什麼」，**不引用 `docs/` 的文件**。
- **文字檔一律 LF**（`.gitattributes` 的 `* text=auto eol=lf`；只有 `tests/sites/` 照原樣保存）。寫檔工具與腳本要寫 LF（Python 用 `newline='\n'`）；工作目錄裡的 CRLF 檔案直接轉成 LF 不算動到別人的變更。
- 型別和模組盡量對應 Chromium 的名字和分層（`FrameView`、`LayerTreeHost`、`ScriptState`……），在註解裡寫出對應的 Chromium 類別。
- **擁有權和借用先設計好，不預設用 `Rc`、`RefCell`、`Arc`**：先想清楚誰擁有、借用能否靜態保證；執行時的計數和借用檢查只在說得出理由時用，寫明註解且不放在熱路徑上。
- **整數運算和轉型寫明溢位時怎麼辦**：照 `crates/base/README.md` 的規則（checked / 飽和 / clamp / `SequenceNumber` / `base::numerics`），證明不會溢位的寫帶理由的 `#[expect]`，不用 `#[allow]`（clippy 和 `sanity.py numerics` 檢查）。
- **Browser 收到不可信輸入的地方寫明為什麼不 panic**：`browser`、`viz`、`viz_platform`、`gl_angle`、`net`、`audio`、`blob_storage`、`indexed_db`、`protocol`、`ipc` 與 `shell` 的四個輸入解析檔案（`automation_session.rs`、`devtools_pipe_handler.rs`、`automation_cookies.rs`、`devtools_http_handler.rs`）打開 clippy 的 `unwrap_used`、`expect_used`、`indexing_slicing`、`panic`、`unreachable`，能不 panic 就改寫，改不了的寫帶理由的 `#[expect]`。renderer 這一側不打開。
- **`unsafe` 只在 `bindings`、`ipc`、`viz_platform`、`media_ffmpeg`、`media_platform`、`gl_angle` 和 `allocator`**，每處必有 `// SAFETY:` 並同步更新對應的 `soundness.md`（見 `.claude/skills/machopo-soundness/SKILL.md`）。
- **renderer 照 process 的邊界寫**：動到跨邊界項目先看 `docs/architecture.md` 的「Process 的邊界」。
- **V8 專屬的程式只在 `bindings` 和 `dom_js`**（量測用的 `gc_bench` 例外）；`dom_api` 和 renderer 與 engine 無關（`docs/architecture.md` 的「V8 和 `unsafe` 的位置」）。

## 第三方的 fork

- **改 fork 要盡量小**，標上 `machopo:` 註解並更新 `README.machopo.md`；rusty_v8、taffy、vello、wasmtime 是 Cargo 的 git 依賴，用 `python3 scripts/ci.py fork <名稱>` 拉到本機改，改完更新 `Cargo.toml` 的 `rev`（rusty_v8 釘 fork 的 CI 做的精簡 commit；先 push fork 再 push machopo）；`elise` 與 `sunaba` 走 crates.io release；`../third_party/wpt` 絕不修改。
- 各 fork（`rusty_v8`、`taffy`、`vello`、`wasmtime`）、`elise`/`sunaba` 與 toolchain 升級的完整流程見 `.claude/skills/machopo-third-party/SKILL.md`。

## 平台

驗收和視窗模式的手動確認只在 macOS（Apple Silicon）上做過；自動測試在開發機和每天的 CI 上跑（`docs/testing.md` 的「CI」），從原始碼編 V8 在 macOS、Linux 和 Windows 11（只有 release）上跑過。在其他平台上碰到的問題，記成 `docs/limitations.md` 的「平台和建置」。
