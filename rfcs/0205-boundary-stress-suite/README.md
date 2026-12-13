# RFC 0205：process 邊界的壓力測試和基準

- 開始日期：2026-12-12
- 狀態：✅ 已完成：2026-12-13（驗收和做過的檢查在 [`progress.md`](progress.md)）
- 路線圖：[RFC 0203](../0203-process-boundary-roadmap/README.md) 的 K2（`roadmap.md` 的「軌道 K：讓規則可以檢查」）；和 K1（[RFC 0204](../0204-process-boundary-checks/README.md)）互不相依，可以同時做
- 細節：無

## 摘要

把 RFC 0203 盤點時用的實測頁面整理成一套固定的壓力測試，讓「守規矩的 renderer 不會被結束」「每一個請求都會結束」「Browser 替一個 renderer 留的不超過它的預算」「一個 renderer 不會讓另一個付代價」這幾個性質有會失敗的測試；寫下熱路徑的清單，把數得出來的效能寫成測試；加上兩種 fuzz 的對端和一個照表送違反訊息的假的 renderer；把 Browser 收 renderer 訊息的 fuzzer 放上每天的 CI。壓力測試和吞吐量在本機手動跑，計數和反面的測試在 `cargo test` 裡。這份不修任何一個現有的問題：現在會失敗的情境照它現在的結果記成預期，之後各份子 RFC 修好一個，就把那一筆拿掉。（例外是做的時候找到的兩個測試路上的記憶體增長，見「CI」。）

## 動機

RFC 0203 的「已決定的事項」第 7、8、9、16 條要靠這份：

- 盤點實測到的二十幾種情況（renderer 被結束、thread 卡住、Browser 的記憶體沒有上限、資料給了別的網站）現在只是 `rfcs/0203-process-boundary-roadmap/probes/` 裡的幾支腳本：只在 Linux 上跑過、從 log 裡找字判斷結果、不在 CI 上。各份子 RFC 修好了沒有、修好之後會不會又壞，沒有東西會說。
- Browser 收 renderer 訊息的 fuzzer 只在本機跑，每次 5 到 10 分鐘（2026-11-22 那次跑 10 分鐘，最後一分鐘涵蓋的邊還在長），沒有人讓它跑到頭。`ipc` 的 TLA+ 模型、Verus 證明、Miri、loom 和 shuttle、四個 fuzzer 也只在本機跑，但它們照 `docs/test-gaps.md` 原本的打算，等 `ipc` 分成獨立的 repo 時由它自己的 CI 跑（RFC 0203 的「已決定的事項」第 16 條），不在這份。
- 「高效」在 RFC 0203 定義成「熱路徑的數字有寫下來、有測試守著」，但這張清單還不存在：現在說不出一個小子資源要送幾則訊息、過幾條 thread，也說不出 machopo 在哪條路上比 Chromium 多做了事。
- Browser 收訊息的 fuzzer 只做位元組的變異、只看 panic、每個輸入最多 64 KiB，找不到「守規矩的 renderer 被當成壞的」這一類，也很難走到要好幾則合法訊息才到得了的狀態。

### 目標

1. RFC 0203 `details.md` 裡每一個標「測」的情況是一個情境：它斷言相關的性質，記 Browser 在過程中長了多少；現在失敗的照現在的結果記成預期。
2. 情境知道 renderer 為什麼不在了（被 Browser 當成壞訊息、自己結束、當掉），不從 log 裡找字。
3. 熱路徑的清單寫下來，數得出來的寫成會失敗的測試；吞吐量在本機量，記下基準。
4. 一個 fuzz 的對端假裝守規矩的頁面（隨機但合法的頁面動作），一個假裝被攻破的 renderer（照訊息的結構產生）；一個可以照表送違反訊息的假的 renderer，給之後的授權和交錯的反面測試用。
5. Browser 收 renderer 訊息的 fuzzer 放上每天的 CI。其餘的照 RFC 0203 的「已決定的事項」第 16 條：計數和假的 renderer 的反面測試在 `cargo test` 裡，跟著現有的每次 push 的 CI 跑；壓力測試和吞吐量在本機手動跑，什麼時候跑寫進 `docs/testing.md` 和 testing 的 skill。

### 不在範圍內

- 修任何一個情境照出來的問題：那是其他子 RFC 的事，這份只把現況記下來。
- K1（RFC 0204）的東西（帶上限的型別和編譯時的大小檢查、`sanity.py` 的只能變短的清單、送的結果的 clippy、`BadMessageReason` 的登記表、訊息旁邊的標註）：它們是編譯、clippy 和 `sanity.py`，本來就在每次 push 的 CI 上。
- 在 CI 上和 Chromium 比：Chromium 只在本機、當參考用。
- 把壓力測試、吞吐量和 `ipc` 的五種檢查放上 CI（RFC 0203 的「已決定的事項」第 16 條）。
- 新的盤點：照 RFC 0203「已決定的事項」第 5 條，之後找到的問題是加一個情境，不擴大這份。

### 預計解決的 `docs/limitations.md` 條目

無（這份不改行為）。更新了 `docs/test-gaps.md` 的「缺少的工具和檢查」裡 Browser 的 fuzzer（上了每天的 CI）和「效能的回歸」這兩列，加了一列「Browser 裡比主人活得久的表」（第 4 階段找到的那一類，之後再查）；`ipc` 的五種檢查那一列照舊（等它分成獨立的 repo）。

## 設計概要

做完之後，從改 machopo 的人看：

- `python3 scripts/test.py boundary` 跑整套，`python3 scripts/test.py boundary <情境>` 跑一個，`--browser chrome` 在 Chrome for Testing 上跑同樣的情境當參考；結果像 WPT 一樣分成「和預期一樣」「意外的失敗」「意外的通過」，非預期的都讓它失敗。修好一個問題的人會看到意外的通過，把預期改掉；弄壞的人會看到意外的失敗。
- 一個情境是 `tests/` 底下新的 `boundary/` 裡的一個 TOML 檔和它的頁面：頁面向伺服器要它要的東西（很大的 body、很慢的 body、轉址、WebSocket），自己檢查頁面看得到的（「每個請求都有結果」），說它做完了；套件從外面看頁面看不到的（「沒有 renderer 被結束」「Browser 長得不超過門檻」「頁面還回答」），和情境記著的現在的結果比。
- 熱路徑的測試像 `cargo test -p style` 裡數比對過幾個 selector 的那種：「載入一個 1 KiB 的 `<script>`，renderer 和 Browser 之間總共 N 則訊息、main thread 收到 M 個 task」，多了就失敗。
- 什麼時候跑：RFC 0203 的每份子 RFC 每段結束時跑 `test.py boundary`；改到 Browser 處理 renderer 訊息的程式時跑相關的情境（和 WPT 一樣，改到哪裡跑哪裡）。熱路徑的計數和假的 renderer 的反面測試在 `cargo test` 裡，每次 push 的 CI 本來就跑。
- `cargo test -p browser` 裡有一個假的 renderer（同一個 process 裡，替 renderer 送訊息、讀 Browser 送給它的），和一張違反檢查的表：之後的子 RFC 加一種檢查，就加一列。
- 每天的 CI 多一個 job：Browser 收 renderer 訊息的兩個 fuzzer。

## 詳細設計

### 情境套件

從 `rfcs/0203-process-boundary-roadmap/probes/probe4.py` 長出來，但不是照搬：

- **一個情境一個描述**（頁面、等什麼、斷言什麼、預期的結果），不是程式裡的一個字串；伺服器的行為由頁面用網址選（「已決定的事項」第 4 條）。
- **伺服器**：本機的 HTTP 和 WebSocket server，提供產生出來的 body（大小、速度、gzip、中途停住）、轉址和「之後改成轉址」、兩個網站（兩個主機名稱，讓跨網站的 iframe 在另一個 renderer 裡）。
- **瀏覽器**：經過 automation pipe 開 `ci` profile 的 machopo（`scripts/bench/common.py` 的那一段），headless；`--browser chrome` 時開 Chrome for Testing（`ChromePipe`）。
- **量**：每秒記 Browser 和每個 renderer 的記憶體、Browser 的 fd 數（Windows 是 handle 數）；斷言用峰值減掉情境開始前的基準；情境結束時看每個 target 的 renderer 還在不在、為什麼不在（`targetCrashed`）。
- **看門狗**：每秒取樣，Browser 超過 6 GiB 就結束它、記成失敗；Linux 上另外用 cgroup、Windows 上用 Job object 當硬上限。盤點時有幾個情境讓 Browser 長到 5 GiB 以上，不能讓它一直長到把開發機的記憶體用光；情境的量只要剛好超過它要碰的那個上限。
- **預期結果**：寫在每個情境自己的檔裡，記到「怎麼失敗」；現在失敗的寫上它對應的 `docs/limitations.md` 的節名（不寫 RFC 的編號）；因平台而不同的寫條件。

### renderer 為什麼不在了

automation pipe 的 `Target.targetCrashed` 原本一律送 `"crashed"` 和 0（`shell` 的 `automation_session.rs`），現在帶上原因（「已決定的事項」第 2 條）：`status` 和 `errorCode` 照 Chrome 的 `base::GetTerminationStatus`（kill 的 `"killed"`、signal 和 Windows 上的其他結束碼是 `"crashed"`、POSIX 上非 0 結束碼的 `"abnormal"`，用完記憶體的 `"oom"`；POSIX 的 `waitpid` status 或 Windows 的結束碼），因為壞訊息結束的一律是 `"killed"`（renderer 看到通道被關，有時在 Browser 的 kill 之前自己先結束；Chromium 的 `ShutdownForBadMessage` 也是用 kill 的結束碼），理由放在 machopo 才有的 `badMessageReason`；跨網站 iframe 的 target 也送（先 `targetCrashed`，再 `targetDestroyed`）。

這會動到 automation pipe 的 CDP 方法，所以要跑 `scripts/bench/` 底下量測工具的測試（`.claude/skills/machopo-benchmarks/SKILL.md`）。

### 熱路徑的清單和計數

清單是 RFC 0203「高效的定義」的第 1 條：renderer 同步等 Browser 的每一個地方，每個畫面、每個輸入事件、每個子資源各送幾則訊息、過幾條 thread，大內容每一條路複製幾次，各自對照 Chromium 的做法。

用 trace 數（「已決定的事項」第 8 條）：訊息的出口和入口、跨 thread 交給別人的地方、複製大內容的地方各有一個 trace event，`shell` 的整合測試開 `MACHOPO_TRACE` 載頁面，數兩個 mark 之間的 event。清單在 `docs/hot-paths.md`（第 10 條），吞吐量用 `bench.py ipc` 量（第 9 條）。

### 兩種 fuzz 的對端和假的 renderer

- **守規矩的對端**（第 12 條）：一個頁面（`tests/boundary/pages/random-actions.html`）照 seed 排好 3000 步隨機但合法的動作（建立、導覽、移除 iframe，開關 worker、port、WebSocket、IndexedDB），斷言沒有 renderer 被結束、頁面最後還會回答。它找的是性質 1 的反例，尤其是訊息交錯。套件裡固定幾個 seed 是情境，`test.py boundary --explore N` 跑 N 個新的。做的時候找到一種新的誤殺（`SrcdocOfUnknownFrame`），留成情境。
- **被攻破的對端**（第 11 條）：serde 的 `Deserializer` 從 fuzzer 的位元組照 `RendererHostMsg` 的定義產生訊息（不是位元組的變異），Browser 給過的 ID 大多照型別名和欄位名從表挑；每個輸入從 commit 了的一頁出發，能走到要好幾則合法訊息才到得了的狀態。第二個 cargo-fuzz 的 target `compromised_renderer`，斷言 Browser 不 panic。
- **假的 renderer**（第 13 條）：同一個 process 裡的 harness（`crates/browser/tests/it/fake_renderer.rs`），一張表（`bad_messages.rs`）照列送「違反某個檢查」的訊息，斷言 Browser 用對的理由結束它（或回答了、之後還要成立的）。原本 `renderer_process.rs` 裡不需要真的 process 的幾個寫死的 `rogue` 搬進表，E1 和 A4 加反面測試時只加一列。

### CI

只加一個：`.github/workflows/nightly.yml` 的 job 跑 `test.py browser fuzz`（第 14 條）。

- 兩個 target（位元組解出來的訊息、被攻破的對端）同時跑，各用 2 核（libFuzzer 的 fork 模式）、各 30 分鐘。要的是 `crates/browser/fuzz/rust-toolchain.toml` 釘的 nightly 和 cargo-fuzz；`browser` 不依賴 V8，從頭建在開發機上 4 個 job 是 6 分鐘、在 runner 上 12 分鐘，3.6 GB，不放進快取。
- 語料存在 Actions 的快取裡，一天天累積，不是每次從頭開始；每次存之前用 cargo-fuzz 的 `cmin` 縮，縮一次兩個合計一兩分鐘以內，所以每次都縮。語料縮過是幾百到幾千份、合計幾百 KB 以內，比 `ci.yml` 的 debug 的快取小得多。
- 成功時 log 裡印出每個 fuzzer 最後一行狀態（走到的邊、跑了幾個），看每天長多少。
- 失敗時把輸入上傳成 artifact；修好時照現在的做法放進 `crates/browser/fuzz/regressions/`，由 `cargo test -p browser` 重放。

決定跑多久之前讓兩個 fuzzer 各跑一小時，找到兩個隨輸入累積的記憶體增長，都在測試和 fuzzer 的路上：沒有通道的 renderer（`RendererLauncher::Detached`）結束時沒有像通道關掉的那樣放掉它在 partition 裡的東西（`RenderProcessHost::shutdown` 現在呼叫 `on_channel_closed`），和共用的測試伺服器記下每一個請求（`TestServer::forget_requests`）。同一類「表比主人活得久」的問題可能還有，記在 `docs/test-gaps.md`。

`ci.yml` 不加 job：計數和反面的測試是 `cargo test`，跟著現有的 `cargo test --workspace` 跑。壓力測試、吞吐量和 `ipc` 的檢查不上 CI（RFC 0203 的「已決定的事項」第 16 條）。CI 的設定由使用者維護（`docs/testing.md` 的「CI」），這份只提出改動，由使用者合入。

### 測試

這份本身就是測試，它自己要證明的是「測試會在該失敗的時候失敗」：

- 套件的工具（格式、預期的比對、標籤、記憶體、伺服器、seed）有不開瀏覽器的測試（`scripts/boundary/boundary_test.py`），並做 mutation；要開瀏覽器的部分由實際跑的情境抓。情境的預期本身是現在失敗的結果，修好時會變成意外的通過。
- 預期結果檔：故意改錯一筆，`test.py boundary` 要報出來。
- 看門狗：一個故意一直長的頁面要在上限被結束。
- 熱路徑的計數、假的 renderer 的表、產生器、`test.py` 跑 fuzzer 的方法：做 mutation（多送一則訊息、不拒絕、不從表挑、不縮語料），測試要失敗。
- 動到 automation pipe 的 CDP 和 `MACHOPO_TRACE`，跑 `scripts/bench/` 的量測工具的測試。

### 分階段

1. **套件和第一批情境**：情境的格式、伺服器、看門狗、預期結果檔、renderer 結束的原因、`test.py boundary`；RFC 0203 `details.md` 裡每一個標「測」的情況；什麼時候跑寫進 `docs/testing.md` 和 testing 的 skill。
2. **熱路徑**：清單（對照 Chromium 的原始碼）、計數的方法、計數的測試、吞吐量的紀錄。
3. **fuzz 的對端和假的 renderer**。
4. **Browser 的 fuzzer 上 CI**：`nightly.yml` 的 job、語料的快取、失敗時的 artifact。

四段照順序做完（2026-12-13）。

## 缺點

- 壓力測試、吞吐量和 `ipc` 的檢查不在 CI 上：漏跑的時候，退步要到下一次有人跑才看得到。每次 push 自動擋下的只有 `cargo test` 裡的計數和反面測試。
- 壓力測試吃記憶體，只能一個一個跑，開發機上也要有看門狗。
- RSS 不等於 Browser 替 renderer 留的量：allocator 留著的、V8 的、GPU 的都在裡面，門檻只能抓大的長法；A1 做完時換成預算表的數字（「已決定的事項」第 3 條）。
- 套件是 Python 寫的，和 `cargo test` 是兩套東西；寫情境的人要會兩邊。
- 多一個要維護的東西：預期結果檔要跟著各份子 RFC 改。
- 套件的預期只在 Linux 上量過；macOS 和 Windows 第一次跑時照量到的補。
- 每天的 fuzzer 只跑 30 分鐘，runner 的核心比開發機慢（被攻破的對端兩天後走到的邊還不到開發機 10 分鐘的）；fork 模式的子 process 幾分鐘就換一個，跨輸入慢慢累積的記憶體看不出來。

## 理由和其他做法

- **不做，各份子 RFC 自己寫測試**：每一份各寫一套，量法不一樣，修好的情況沒有人守著；RFC 0203 決定之後的實作不能打破它達成的，靠的就是這一套固定的測試。
- **把情境寫成 `tests/scenarios/` 的情境**：情境的格式是給「視窗裡看得到的行為」的，沒有量記憶體、沒有自己產生 body 的伺服器、沒有 renderer 結束的原因；加進去會讓情境的格式長出一半和它無關的東西。（不選，「已決定的事項」第 1 條。）
- **寫成 `shell` 或 `browser` 的 Rust 整合測試**：型別檢查、和 `cargo test` 一起跑；但會吃幾 GiB 記憶體的測試放進 `cargo test --workspace` 會讓每個人的本機測試變慢、變得不可靠。（不選，「已決定的事項」第 1 條。）
- **只上 CI、不在本機跑**：各份子 RFC 做的時候要在本機看到自己修好了沒有。
- **全部放上每天的 CI**（2026-12-12 的草稿原本這樣寫）：壓力測試要幾 GiB 記憶體，在 runner 上容易不穩，nightly 常常是紅的就沒有人看；`ipc` 很少改，每天花一小時以上跑 Miri 多半在重跑一樣的東西；五種工具要另外裝，target 目錄和 debug 的快取搶 10 GB。2026-12-13 改成只放 Browser 的 fuzzer（RFC 0203 的「已決定的事項」第 16 條）。

## 先例

這一節是 2026-12-12 從搜尋結果和文件讀的，沒有讀原始碼；標「憑記憶」的沒有查證。

- **壞訊息的測試**：Chromium 的 browser test 有 `RenderProcessHostBadIpcMessageWaiter`，等一個 renderer 被結束、拿到 `bad_message` 的理由來斷言（搜尋看到它在 `extension_security_exploit_browsertest.cc`；`bad_message::ReceivedBadMessage` 記 log、記 histogram、結束 process）。這份的「renderer 為什麼不在了」照這個做。
- **照結構 fuzz IPC**：Chromium 的 MojoLPM 從 `.mojom` 的定義產生 protobuf 的格式，用 libprotobuf-mutator 變異，建議的目標是 Browser 實作、renderer 叫得到的介面，鷹架在 `content/test/fuzzer/mojolpm_fuzzer_support.h`。Firefox 從 2024 起在 production 跑 Nyx 的 snapshot fuzzing：整個 Firefox（parent 和 content process）做成快照，每次 fuzz 完還原。WebKit 有給測試用的 `window.IPC`（ASAN 和 debug build 才有），讓網頁的 JS 直接送 IPC 訊息。這份的「被攻破的對端」照 MojoLPM 的想法（從訊息的定義產生），規模小得多。
- **記憶體的回歸**：Firefox 的 AWSY 每個 build 量 TP6 的頁面和基本的記憶體用量，結果在 Perfherder。Chromium 有記憶體的 perf bot（憑記憶）。這份量的是「頁面做某件事時 Browser 長多少」，比它們窄。
- **IPC 的效能**：Chromium 有 `mojo_perftests` 量訊息的成本（憑記憶）。這份不量單則訊息的成本，量的是每條熱路徑送幾則、複製幾次。

## 已決定的事項

2026-12-13 確認：

1. **壓力測試的套件是 `scripts/` 底下的 Python，`test.py boundary` 跑**，從 `probe4.py` 和 `scripts/bench/common.py` 長出來。理由：邊產生邊送的伺服器（1.5 GiB 的 body 不佔測試自己的記憶體）、三個平台的記憶體讀法（`common.py` 的 `peak_memory`）、同一個情境開 Chrome 對照（`ChromePipe`）在 Python 這一側都已經有；Rust 這一側三樣都沒有（`net::TestServer` 的 body 是整塊 `Vec<u8>`，`crates/` 裡沒有開 Chrome 的程式）。沒有型別檢查的補法：解析 `targetCrashed` 的原因集中在一處、有單元測試，格式在 Rust 這一側由 `shell` 的 `automation_pipe.rs` 守。熱路徑的計數和假的 renderer 的表不受這一條影響，照舊是 `cargo test`。不選 Rust 的 `shell` 整合測試（`MACHOPO_SLOW_TESTS` 的開關、`--profile ci`）：上面三樣都要新寫，吃記憶體的測試還得強制一條 thread。不選擴充 `tests/scenarios/` 的格式：那是給畫面上看得到的行為的。Chromium 的分法相近（憑記憶，沒有讀原始碼）：壞訊息和 renderer 被結束的斷言在 C++ 的 browser test，記憶體的量測是 Python 的 Telemetry；Firefox 的 AWSY 也是 Python。
2. **renderer 為什麼結束了，由 automation pipe 的 `Target.targetCrashed` 說**：分頁和跨網站 iframe 的 target 都送（iframe 的先送 `targetCrashed`，再送原本的 `targetDestroyed`；現在 iframe 的 renderer 結束時只有 `targetDestroyed`，和頁面移除 iframe 分不出來）。`status` 和 `errorCode` 照 Chrome 的 `base::GetTerminationStatus` 和 target handler 的 `TerminationStatusToString`：POSIX 上 SIGKILL、SIGINT、SIGTERM 是 `"killed"`（Browser kill renderer 用 SIGKILL），其他 signal 是 `"crashed"`，非 0 的結束碼是 `"abnormal"`；Windows 上沒有 signal，結束碼 1（`TerminateProcess` 的，Browser 和工作管理員 kill 時用的）和除錯器、Ctrl-C 的幾個碼是 `"killed"`，7012（sandbox 的記憶體上限）是 `"oom"`，其他非 0 的一律是 `"crashed"`。`errorCode` 照 Chromium 是 POSIX 的 `waitpid` status（signal 在低位，結束碼在第二個 byte）和 Windows 的結束碼。和 Chrome 不同的四處，都是為了讓壓力測試分得出每個 renderer 為什麼不在：用完記憶體的一律是 `"oom"`（Windows 的 Job 上限，和 V8 的 heap 用完時 renderer 的結束碼；Chromium 的 renderer 在後者當掉，只有 Windows 上說 `"oom"`）；Chromium 沒有點名的 signal（它只點名 SIGABRT 等七個會當掉的）它說 `"normal"`，machopo 算 `"crashed"`；`"normal"` 和 `"oom"` 也送（Chrome 的 frame 的 agent host 對這兩種只 detach，不送）；子 frame 的 `errorCode` 是它自己的 renderer 的（Chrome 的是整個 WebContents 的 `GetCrashedErrorCode`，main frame 沒當掉時是 0）。Browser 因為壞訊息結束的一律是 `"killed"`，不管它的 process 後來怎麼結束（`errorCode` 照實際的）：Browser 關掉通道時 renderer 會自己結束，常常搶在 kill 之前以 0 結束，照 process 的結束狀態說的話，同一件事有時 `"killed"`、有時 `"normal"`（2026-12-13 第 1 階段的壓力測試裡看到；Chromium 的 `ShutdownForBadMessage` 經過 POSIX 的 `Process::TerminateInternal` 直接送 `SIGKILL`，是 `"killed"`，讀 main 的原始碼）。renderer 是 Browser 的 thread 時沒有 process 可讀：不是因為壞訊息結束的是 `"crashed"`，`errorCode` 是 0。壞訊息的理由放在 machopo 才有的 `badMessageReason`（`BadMessageReason` 的名字，沒有理由時不帶這個欄位）。Browser 在 kill renderer 時記下理由，在 frame 標成 renderer 不在時記下結束的資訊（之後 renderer 的 host 可能已經不在表裡了）。要改 `browser`（記住理由）、`shell`（送）和 `protocol`（一個欄位），動到 CDP，所以跑 `scripts/bench/` 的四個量測工具的測試。Chrome 的壞訊息理由不進 DevTools，只進 crash key、UMA、trace 的 `content::ReceivedBadMessage` 和 log；子 frame 的 agent host 在 renderer 結束時經過 `NotifyCrashed` 送 `targetCrashed`，frame 還是 target（2026-12-13 讀 Chromium main 的 `kill_posix.cc`、`kill_win.cc`、`kill.h`、`target_handler.cc`、`render_frame_devtools_agent_host.cc`、`bad_message.cc`。草稿原本寫「非 0 的結束碼是 `"abnormal"`」，那只是 POSIX 的；Windows 上是 `"crashed"`）。不選在 log 裡找字：措辭一改測試就默默不準。不選測試專用的環境變數寫檔：正式的程式多一條只給測試的路，DevTools 什麼也拿不到。不選照 Chrome 寫進 trace：每個情境都要開著 trace，搬幾 GiB 的情境的開銷沒有量過。
3. **「Browser 長了多少」先量 process 的記憶體，A1 做完改看預算表**：每秒取樣一次（曲線和看門狗用），斷言用峰值減掉情境開始前的基準（`scripts/bench/common.py` 的 `peak_memory`：Linux 的 `VmHWM`、macOS 的 phys footprint 歷來最大值）。門檻是每個情境一個絕對值，預設 128 MiB，情境要放寬時寫理由；128 MiB 第 1 階段量過之後留著：什麼都不搬的情境（`nothing`）六次都長 31～33 MiB，有 4 倍的空間（2026-12-13）。不用「頁面搬的量的幾分之一」：修好之後 Browser 替 renderer 留的不該跟著內容大小變大（走 data pipe 時只留 pipe 的容量），用比例的話一個搬 10 GiB 的情境長了 2.5 GiB 也過。改看預算表是 A1 的範圍（寫在 RFC 0203 的路線圖 A1 那一列和它開始時要定的題目裡），由 A1 做，不是這份之後才考慮的事。不選讓 Browser 經過新的 CDP 方法報 allocator 的統計：C 寫的部分不經過 mimalloc，看不到，而且仍然不是「替誰留的」。不選等 A1：那之前壓力測試就沒有記憶體的斷言。Chrome 和 Firefox 也是量 process（Chrome 的 private memory footprint、Firefox 的 AWSY 的 resident 和 explicit），要細節再開專門的 dump，沒有替哪個 renderer 留的帳（憑記憶，沒有讀原始碼）。
4. **現在會失敗的情境照現在的結果記成預期，寫在情境自己的檔案裡**：情境和預期放在 `tests/` 底下新的 `boundary/`（每個情境一個檔、頁面在 `pages/`、格式的說明是英文的 `README.md`），跑它的程式在 `scripts/` 底下新的 `boundary/`，`test.py boundary` 呼叫它；檔案的格式第 1 階段用 `probe4.py` 的一個情境做原型時定，2026-12-13 照原型確認：一個情境是一個 TOML 檔（標準函式庫讀得了、可以寫註解）加上 `pages/` 裡的頁面；TOML 寫頁面、時限、記憶體的門檻和 `[expected]`（`result` 是一次跑的標籤的集合，`limitation`、`intermittent`，平台不同的寫在 `[expected.linux]`、`[expected.mac]`、`[expected.win]`）；頁面用 `harness.js` 的 `expect(名稱, promise, 預期值, 秒數)` 做自己的檢查、`done()` 說做完了，檢查一開始就回報 pending，頁面卡住時也知道停在哪一個；標籤是 `renderer-gone:<page|iframe>:<status>[:<理由>]`、`browser-memory`、`browser-ended`、`watchdog`、`page:<檢查>`、`not-done`、`unresponsive`（格式的說明在 `tests/boundary/README.md`）。伺服器的行為不寫在情境裡，由頁面用網址選（`/big?mib=200&rate=…&stall`）：伺服器沒有每個情境的設定，頁面拿到別的瀏覽器也照樣開得起來；代價是要看頁面才知道伺服器送了什麼。預期記到「怎麼失敗」（例如 renderer 被結束和它的理由、Browser 超過門檻、請求沒有結束、頁面不再回應），從一種失敗變成另一種也算非預期；記憶體只記超過門檻，不記數字。每個預期的失敗寫上它對應的 `docs/limitations.md` 的節名（不寫 RFC 編號），`test.py boundary` 檢查那一節存在。不穩定的照 WPT 的規則：寫成結果的清單，一定要有註解說找到了什麼。任何非預期的結果，包括意外的通過，都讓 `test.py boundary` 失敗，修好的那一份在同一個改動裡更新預期。做每個情境前先查 WPT 有沒有測同一件事（頁面自己看得到的，例如 `load`、`error` 沒有觸發、`history.state` 給到別的網站）：有的話加進 `tests/wpt/include.txt`，情境只留頁面外才看得到的斷言（renderer 是否被結束、記憶體），同一件事只測一次。不選修好了才放：修好之前沒有人守，量法也不一致。不選放進 `tests/reftests/`（wptrunner 經過 machopodriver）：它只看得到頁面裡面，拿不到 renderer 結束的原因（只有 `CRASH`、`TIMEOUT`），不量記憶體、一次只看一個頁面，`.ini` 的狀態記不了失敗的理由；Chromium 的這類測試在 C++ 的 browser test、Firefox 的在 mochitest-browser-chrome，都不在頁面測試的 harness 裡（憑記憶）。
5. **壓力測試用 `ci` profile 跑（release 加上 debug 的檢查和溢位檢查），看門狗兩層，情境的量只要剛好超過相關的上限**：同一個情境在不同的 build 上結果不同（RFC 0203 `details.md` 的實測：4 個 100 MiB 的 `<img>` 在 debug build 上 renderer 被殺、在 release build 上正常；1,100 個 `backdrop-filter` 在 release 上是壞訊息、在 debug 上是 compositor 的 `debug_assert` panic），所以預期結果和 build 綁在一起，固定用 `ci` profile：速度接近使用者跑的，`debug_assert` 照樣抓得到，也是 nightly 的 `reftest`、`wdspec` 用的那一種（照 Chromium 的 release bot 開著 DCHECK）。代價是第一次跑要另外編一份。看門狗：每秒取樣，超過 6 GiB 就結束 machopo、記成失敗；Linux 上另外用 `systemd-run --user --scope -p MemoryMax=… -p MemorySwapMax=0` 包住 machopo 當硬上限（失控的 mutation test 曾經吃光開發機的記憶體，連工作階段都被 OOM 帶走，光靠取樣來不及）；macOS 沒有 cgroup，只有取樣。情境的量：剛好超過它要碰的那個上限就好（例如一則訊息的上限 128 MiB，就搬 200 MiB），不照盤點時的 1.5 GiB：門檻是固定的 128 MiB，搬多了不會多抓到什麼，量小跑得快、離看門狗也遠。不選 debug build：慢，和時間有關的結果和使用者看到的不同，會記到只在 debug 才有的失敗。不選 release 或 `perf`：少了 `debug_assert` 這一層。
6. **Linux、macOS、Windows 都支援**：RFC 在三個平台上都有人做（`rfcs/README.md` 的索引裡，最近的 macOS 和 Windows 11 各有十份上下），套件少一個平台，在那個平台上做的子 RFC 就沒辦法照 RFC 0203 的「已決定的事項」第 16 條在每段結束時跑。草稿原本不支援 Windows 的兩個理由不成立：`ci` profile 以 release 為底；`scripts/bench/common.py` 已經讀得到 Windows 的記憶體峰值，renderer 的 pid 由 `SystemInfo.getProcessInfo` 給，三個平台一樣。要補的都用 `ctypes`、不加套件：每秒的目前值（Linux 的 `VmRSS`、macOS 的 `proc_pid_rusage`、Windows 的 `GetProcessMemoryInfo`），硬上限（Linux 的 cgroup、Windows 的 Job object 的記憶體上限，machopo 自己也用 Job 管 renderer，Windows 允許巢狀；macOS 沒有，只有取樣），fd 和 handle 的數目（`/proc/<pid>/fd`、libproc 的 `PROC_PIDLISTFDS`、`GetProcessHandleCount`）。盤點只在 Linux 的 headless 上測過，三個平台的 `ipc` 平台層不同，結果可能不同：因平台而不同的預期照 WPT 的 `.ini` 寫條件（例如 `if os == "win"`）；第 1 階段驗收時在三個平台上各跑一次、記下各自的預期，在某個平台上第一次跑出不同的結果時，查清楚是平台本來就不同還是 bug。不選只支援 Linux 和 macOS（草稿原本的），也不選先只做 Linux。
7. **保留本機的 Chrome 模式，只當參考**：`test.py boundary` 可以在 Chrome for Testing（`bench.py` 釘的版本，三個平台都有）上跑同樣的情境，報告裡和 machopo 並排，不當預期。不用系統的 Chromium（`probe4.py` 用的是 Fedora 的，只有 Linux 有）。記憶體拿 machopo 的 Browser 和 Chrome 所有不是 renderer 的 process 的加總比（照 Chrome 的 `SystemInfo.getProcessInfo` 給的種類分）：machopo 的 `net` 和 Viz 在 Browser 的 process 裡，Chrome 的網路和 GPU 各在自己的 process（憑記憶），只看 Chrome 的 browser process 會少算。新增情境時在 Chrome 上跑一次、它要過，證明情境本身合理，結果記進 `progress.md`；Chrome 沒過的情境，在情境裡寫明為什麼還留著。不選不做 Chrome 模式：情境和門檻合不合理就沒有東西對照。不選每次都跑 Chrome、拿它的結果當預期：時間加倍，兩邊的 process 分法不同，記憶體的數字不能直接當預期。

2026-12-13 確認（第 2 階段）：

8. **熱路徑用 trace 數**：在訊息的出口和入口（`protocol::control_channel` 的送和收、renderer 是 Browser 的 thread 時直接搬過去的那條路）、跨 thread 交給別人的地方、複製大內容的地方各加一個 trace event，訊息的帶著它的種類（serde 的 variant 名，不加套件，只在開 trace 時算）；`shell` 的整合測試開 `MACHOPO_TRACE` 載頁面，數兩個 mark 之間的 event，多了就失敗。`ipc` 裡面的複製用 `tracing` 的 span（`ipc` 之後要獨立，不依賴 machopo 的 `trace_event`；做的時候從 event 改成 span，和 `trace_event!` 一樣先看 level，複製花的時間也看得到）。理由：每個 process 一份的 trace 和讀它的測試都已經有，process 和 thread 兩種 renderer 都數得到；沒開 trace 時每個點只多一次讀取；Firefox 的測試也是這樣數（profiler 的 IPC marker：`browser_startup_syncIPC.js` 的同步 IPC 白名單和 `maxCount`、IME 的 `SetInputContext` 數到 0 則），Chromium 的 trace 也有每則收到的訊息（`interface_endpoint_client.cc` 的 `"toplevel,mojom"`）和每次 post task 的 event，但沒有測試去數（2026-12-13 讀三家的原始碼，見 `progress.md`）。不選計數器加 machopo 自己的 CDP 方法：每則訊息都付一次 atomic 的加法，renderer 的計數器要經過通道問、問的訊息本身改了計數，thread 和複製一樣要加點；三家都沒有這樣做。不選每個介面放 mock 的單元測試當主要的做法（Chromium 的，例如 `input_router_impl_unittest.cc` 斷言 6 個 wheel 合成 1 則；WebKit 各功能的 `ForTesting` 計數器）：只看得到一個介面，看不到整條路上的 thread 和複製，每條路要一套假的對端；一條路剛好只經過一個已經有假的對端的介面時照樣可以用。不選 `base::census`：要另外編一份帶 feature 的，`cargo test` 裡沒有。
9. **吞吐量用新的 `bench.py ipc` 在本機量，基準記在 `progress.md`**：量大的 `fetch()` body 從網路到頁面、不走串流的子資源、跨 process 的小訊息來回的延遲（兩種：對別的網站的 iframe `postMessage` 來回，和寫一個 cookie 再讀回來的同步等）、大的 `postMessage`；和 Chrome for Testing 並列，`--against REV` 換成比兩個版本，用法寫在 `docs/benchmarks.md`。這份記下基準，之後每份子 RFC 驗收時在同一台機器上對它。做的時候改的（2026-12-13）：加了和 Chrome 並列（其他的 bench 工具都和 Chrome 比；只有 machopo 自己的基準，看不出哪一個 case 比 Chrome 差多少、子 RFC 該先改哪一條路），小訊息分成兩種（renderer 之間經過 Browser 的來回，和 renderer 等 Browser 的來回）；同步等原本打算量 `navigator.cookieEnabled`，Chrome 讀它不經過 IPC（只讀 frame 的設定），改成寫了再讀的 cookie，兩邊都要問一次。理由：RFC 0203 的「已決定的事項」第 16 條定了吞吐量在本機手動量；數字只能和同一台機器比；三家的 IPC 量測也都是本機手動、沒有 gate（Chromium 的 `ipc_perftests`、`mojo_perftests` 不在 perf bot 的清單裡，WebKit 的 `ConnectionSendBenchmark` 預設關閉、只印到 stdout，Firefox 沒有 IPC 的 microbenchmark），上 dashboard 的只有端到端的 benchmark。不選經過 `metrics.py` 放上 machopo.org：要一台固定的機器定期跑，現在沒有。
10. **熱路徑的清單放在新的 `docs/hot-paths.md`**：每一列是一條路（幾則訊息、經過幾條 thread、大內容複製幾次、會不會同步等）、Chromium 怎麼做、哪個測試守著；`docs/README.md` 的「每份文件放什麼」加一列。理由：表有幾十列，之後每份子 RFC 都會改到，放在自己的文件裡 `docs/architecture.md` 不用一直跟著改。不選 `docs/architecture.md` 的新的一節：同一個理由。不選 `crates/protocol/` 裡、和之後由程式產生的訊息總覽放在一起：熱路徑跨好幾個 crate（renderer 的 thread、`net`、Viz），那份總覽是一則訊息一列。三家都沒有這樣的文件（Chromium 的 `life_of_a_frame.md`、Firefox 的 `Silk.md` 只寫步驟和 thread 的順序，WebKit 沒有）。

2026-12-13 確認（第 3 階段）：

11. **被攻破的對端照 serde 的定義產生訊息**：一個 serde 的 `Deserializer`，不從訊息讀，從 fuzzer 的位元組讀：variant 照位元組挑，數字和字串從位元組來；Browser 給的 ID 照型別名（`LocalFrameToken`、`PortId` 這些 newtype）和欄位名（裸 `u64` 的 `loader`、`navigation_id`）從一張表挑，偶爾給一個表裡沒有的；URL 的欄位從這一頁、同源的路徑、別的網站、`blob:`、`data:`、亂的字串裡挑。表由 harness 填：先走一段合法的開頭（導覽、假的 renderer 照常回 commit），之後 Browser 送給假的 renderer 的每一則裡的 ID 都記下來。renderer 在同一個 process 裡（`RendererLauncher::Detached`），每一步是送一則產生的訊息、Browser 導覽、renderer 斷線或等網路；現在的位元組 fuzzer 和它的 regressions 留著，這是第二個 target。斷言 Browser 不 panic；不超過預算等 A1 的預算表。裸 `u64` 的 ID 靠欄位名，有一個測試看每一個這樣的欄位產生出來拿得到表裡的值（改了名字會失敗，不會悄悄變淺）。理由：`protocol` 的型別一行不改、不加 feature，協定改了它跟著變（和 MojoLPM 從 `.mojom` 產生一樣），47 處 token 不用一處一處標；和 `protocol::message_name` 同一個手法。Browser 給的 ID 一定要從表挑：token 是 16 個位元組的不可猜的值，亂數一則就被當成壞的。MojoLPM 只對它指的物件（remote、receiver）用一張小整數的表（`mojolpm.h` 的 `Context::GetInstance`，超過的取模），token 和 URL 照 proto 的亂數，因為 Mojo 的身分在管道上；machopo 的 token 在欄位裡，所以表用到欄位上，這是照 Firefox 的 `IPCFuzzController` 從看過的狀態挑 port、actor、seqno 的想法。不選 `arbitrary` 的 derive 放在 `protocol` 的 feature 後面：產生的一樣，但 derive 要加到訊息用到的每一個型別（`gfx` 的也是），`ipc` 帶 OS handle 的要手寫，15 個 ID 的欄位要一個一個加屬性。不選每種訊息手寫產生器：82 種，協定改了要跟著改、漏了不會失敗；三家都沒有對整個協定這樣做（Chromium 只手寫了 URL 這一種，Fuzzilli 的 `UrlMojomTypes.swift`）。不選照 Firefox 只結構化信封：machopo 的 ID 在內容裡。
12. **守規矩的對端是由 seed 決定的動作清單，固定幾個 seed 是情境，另有手動的探索模式**：頁面裡的產生器從 seed 先排好整份清單（哪個動作、對哪個物件、隔多久：建立、導覽、移除 iframe，開關 worker、port、WebSocket、IndexedDB），清單只由 seed 決定，不一定的只有它和 Browser 的交錯。套件裡 3 個 seed 是情境，照現在的格式斷言沒有 renderer 被結束、頁面最後還會回答；`test.py boundary --explore N` 跑 N 個新的 seed，印出結果和套件裡的 seed 記著的都不一樣的 seed（2026-12-13 做的時候改的：原本是印出失敗的，可是已知的 `DetachUnknownFrame` 讓三分之一的 seed 照樣失敗，新的錯會被埋在裡面）和每個 seed 做到清單的第幾個，最後是各種結果各有幾個；要留的寫成情境（`seed = …`）。探索模式不上 CI（一個 seed 十到二十秒，要啟動 machopo）。現在的 `object-churn`、`frame-churn` 不動。理由：套件的格式只多一個 `seed`，伺服器只多一種回報（做到清單的第幾步：做的時候發現頁面被結束之後問不到，只能在做的時候一路報給伺服器），失敗的 seed 就是重播要的全部，不用像 Grizzly 那樣存頁面和縮減；同一個 seed 重跑不保證再失敗（交錯和時間有關），這是隨機壓力的本質，記成限制。三家的對應（Chromium 的 Domato 和 DomatoLPM、Firefox 的 Grizzly 和不公開的 Domino；WebKit 只有 2004 年的 `Tools/mangleme`）都只看 crash，而且把收到壞訊息就結束 renderer 關掉（Chromium 的 `--disable-kill-after-bad-ipc`），沒有一家找守規矩的 renderer 被誤殺，所以沒有可照抄的。不選 coverage-guided（照 DomatoLPM 在完整的 browser 裡讓 libFuzzer 產生頁面）：machopo 沒有這個架子，renderer 在別的 process，coverage 收不回來，成本遠高。不選只有固定 seed：新的交錯只靠那 3 個碰到，探索模式只多一點程式。
13. **假的 renderer 是同一個 process 裡、用 Rust 寫的表，和被攻破的對端共用 harness**：在 `crates/browser/tests/it/`，renderer 是 `RendererLauncher::Detached`，Browser 給過的 ID 記在第 11 條的那張表。每一列是名字、從哪個狀態開始（一開始、文件 commit 之後、有別的網站的 iframe 之後……）、一個從 Browser 給過的 ID 造出訊息的函式、預期的 `BadMessageReason`；一個測試跑完每一列，最後一起列出不對的。訊息走 `WebContents::deliver_from_renderer`，和從真的通道讀進來一樣經過 IO thread 那一層的檢查。現在子 process 的 rogue 裡不需要真的 process 的五種搬進表（另一個 loader 的 cookie、沒有 frame 的 storage area、兩種 blob URL、沒有 initiator 的請求）；通道自己拒絕的、Viz 的通道上的、記憶體用完的留在子 process，另一個 loader 的 cookie 也留一個，守「process 真的被結束、分頁顯示 renderer 不在了」那一段。理由：訊息有型別，協定改了編譯就不過；不開 process，快，機器忙時也穩；加一種反面測試是加一列。Chromium 的 `security_exploit_browsertest.cc` 幾乎一個 exploit 一個測試（144 個，只有 `BeginNavigationInvalidTransition` 在測試裡用 12 列的表），攔下真 renderer 的訊息改寫（`FrameHostInterceptor`）或直接叫 Browser 的實作（`PwnMessageHelper`），用 kill waiter 讀回 `BadMessageReason`；Firefox 沒找到這種測試；WebKit 一個 HTML 一個案例，預設不結束 process，比錯誤字串。不選子 process 的 rogue 改成表：每一列一個 process，而且每一種起始狀態要在子 process 裡寫一個等 ID 的函式（像現在的 `rogue_on_commit`）。不選一個案例一個測試：加一種要寫一個測試。不選資料檔加 `$loader` 這種預留位置：型別錯了跑起來才知道，替換要自己寫，只是換個地方寫。表只有 `RendererHostMsg`、只送到主 frame 的 local root；Viz 的通道和別的 local root 等要用的子 RFC 再加入口。
14. **Browser 的 fuzzer 在 `nightly.yml` 的一個 job 裡，兩個 target 同時跑、各用 2 核（libFuzzer 的 fork 模式）、各 30 分鐘；語料存在 Actions 的快取，每次存之前都縮**（2026-12-13 確認）。
    - 時間：在開發機上一個核心跑一小時（`progress.md` 的「第 4 階段：Browser 的 fuzzer 上 CI」），兩個的邊到一小時都還在長（最後 30 分鐘 2.0% 和 2.6%），前 30 分鐘已經到一小時的 97% 到 98%；`ipc` 的四個幾分鐘就到頭。語料一天天累積，每天的時間疊上去。60 分鐘的話 job 約 80 分鐘，成為 nightly 最久的 job（現在最久的是 GC 的 fuzz，約 25 到 40 分鐘）；30 分鐘的 job 約 45 分鐘，看幾天 coverage 怎麼長再決定要不要加長，改的是 workflow 裡的一個數字。
    - fork 模式：子 process 最多跑 5 分鐘就換一個，跨輸入慢慢累積的記憶體到不了上限（這次找到的洩漏就是這種，記在 `progress.md`；這類問題之後另外查，見 `docs/test-gaps.md`）。libFuzzer 在 fork 模式預設不把記憶體用完和卡住當失敗，這裡打開（`-ignore_ooms=0`、`-ignore_timeouts=0`），單一輸入用完記憶體或卡住仍然是失敗。
    - 兩個都放：被攻破的對端走到的邊幾乎是另一個的兩倍（23.8k 比 12.8k），很多路只有從 commit 了的頁面出發才走得到。
    - 快取：一份放兩個 target 的語料（同一個 job），鍵是 `browser-fuzz-corpus-<run_id>-<run_attempt>`（重跑同一次 run 的 job 時 `run_id` 不變），用前綴 `browser-fuzz-corpus-` 讀最新存的一份；fuzzer 失敗也存；鍵裡不放程式碼的 hash：訊息的格式改了，舊的輸入照樣能當種子，縮的時候用不到的會被丟掉。7 天沒有讀被清掉時從空的開始，只是少了累積。
    - 縮：`cargo fuzz cmin`，開發機上一小時的語料兩個合計約 2 分鐘。
    - 各家：ClusterFuzzLite（GitHub Actions 上的）的範例每 6 小時跑一次 3600 秒、所有 target 平分，預設一核、可打開平行，每天縮，沒有另外的 repo 時語料存成 artifact；ClusterFuzz 很多台機器一直跑，語料在 GCS、每天縮；Firefox 每台機器開核心數個 libFuzzer 一直跑，語料在 GCS、定期合併再縮；WebKit 自己的 CI 不跑 libFuzzer 的 target（OSS-Fuzz 上的 `jsc` 是 blackbox）。
    - 不選每個 target 一個 runner、各 4 核：每天多佔一個 runner，nightly 已經有 GC 的 fuzz 佔兩個。不選一個接一個、各 1 核（`test.py` 原本的做法）：runner 的 4 核只用 1 個。不選只放位元組的那一個。不選存成 artifact：拿最新的一份要自己用 API 找（ClusterFuzzLite 的程式碼還留著「要確定拿到最新的」的 TODO）；不選 commit 進 repo：CI 要寫入權限、每天一個 commit。不選每週縮或不縮：語料和每次開始時重跑整份語料的時間會一直長。

## 待決定

無。

## 之後的可能

- 情境在 macOS 的視窗模式（有 GPU 的 shared image）上跑：盤點只在 headless 上測過。
- 熱路徑的計數接近 Chromium 之後，考慮固定機器上的時間量測（`docs/test-gaps.md` 的「缺少的工具和檢查」裡「效能的回歸」那一列）。
