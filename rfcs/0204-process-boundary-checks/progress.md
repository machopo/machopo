# RFC 0204 的進度：process 邊界規則的靜態與編譯期檢查（K1）

開始日期：2026-12-13
完成日期：2026-12-13（Windows 11，toolchain 見 `rust-toolchain.toml`）

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 第 1 段：`protocol_macros`、`MaxWireLen`、雙軌有界容器與 `sanity.py` 無界清單 | 完成 | 2026-12-13 |
| 第 2 段：5 個邊界 crate `let_underscore_must_use`、`BadMessageReason` 窮舉表、無界佇列清單與 panic lint | 完成 | 2026-12-13 |
| 第 3 段：精簡訊息標註與總覽、邊界規範文件、skill 與 CI 收尾 | 完成 | 2026-12-13 |

## 驗收

| 領域 | 測了什麼 | 怎麼驗證 |
| --- | --- | --- |
| 規則 1（大小有界） | `protocol_macros` 的 `#[derive(MaxWireLen)]`、`#[wire_len(check_message_limit)]`、`#[wire_len(legacy_unbounded)]`、`IS_FULLY_BOUNDED` 傳遞斷言與 `#[serde(skip*)]` 拒收；`BoundedString`、`BoundedVec`、`BoundedBigBuffer`、`BoundedRelayBuffer`、`BoundedWire` 的建構上限、精確邊界、惡意長度反序列化預配置夾限與真實 `ipc::codec::encode(..., NoRegions)` 最壞線材長度核對；6 個 `compile_fail` doctests（改用 rustdoc `compile_fail` 取代原訂 `trybuild`，零外部新依賴且不增加額外測試 binary）；13 個跨行程協定模組全部 derive `MaxWireLen` 與 `sanity.py boundary` 鎖定 `PROTOCOL_LEGACY_UNBOUNDED`（10 檔 322 處）只減不增 | `cargo test -p protocol_macros -p protocol`；`python3 scripts/sanity.py boundary`；`python3 scripts/sanity_boundary_test.py` |
| 規則 2（送訊結果） | 5 個邊界 crate（`browser`、`renderer`、`compositor`、`viz`、`protocol`）開啟 `#![warn(clippy::let_underscore_must_use)]`（測試放行）；清理 48 處非 send 忽略值、為 217 處既有 `.send()` 舊債標上帶理由 `#[expect]`；`sanity.py boundary` 禁 `#[allow]` 並鎖定 35 檔 217 處舊債只減不增 | `cargo clippy -p protocol -p compositor -p viz -p browser -p renderer --all-targets -- -D warnings`；`python3 scripts/sanity.py boundary`；`python3 scripts/sanity_boundary_test.py` |
| 規則 4（兩邊檢查）與佇列／通道清單 | `crates/browser/src/bad_message.rs` 新增 `BadMessageGuard`（`SenderChecked`／`CompromisedOnly`／`LegacyPending`）與編譯期窮舉 `BadMessageReason::sender_guard()`（48 種：11 `CompromisedOnly`、37 `LegacyPending`），單元測試與 `sanity.py boundary` 雙重鎖定 `LegacyPending` 只減不增；`sanity.py boundary` 鎖定 `BROWSER_SIDE` 無界 channel（17 檔 30 處）與跨行程通道建立位置（3 檔 7 處）只減不增 | `cargo test -p browser --lib bad_message::`；`python3 scripts/sanity.py boundary`；`python3 scripts/sanity_boundary_test.py` |
| 不可信輸入 panic lint | `crates/protocol` 全 crate、`crates/ipc` 全 crate 與 `crates/shell` 4 個輸入解析檔案（`automation_session.rs`、`devtools_pipe_handler.rs`、`automation_cookies.rs`、`devtools_http_handler.rs`）開啟 5 項 panic lint（`unwrap_used`、`expect_used`、`indexing_slicing`、`panic`、`unreachable`）；補上 `ipc::data_pipe::tests::partial_read_preserves_remaining_chunk_bytes` 與 `protocol` 的 `automation::error_data_is_preserved_in_json` | `cargo clippy --workspace --all-targets -- -D warnings`；`cargo test -p protocol -p ipc -p shell` |
| 精簡標註、規範文件與 CI | 13 個頂層訊息 enum 全部 135 個非預設 variant 附單行 `/// @boundary` 標註（84 個固定預設 variant 不重複貼樣板）；`scripts/protocol_overview.py` 產出並核對 `crates/protocol/MESSAGES.md`；更新 `docs/architecture.md`、`docs/testing.md`、新增 `crates/protocol/README.md`、更新 `crates/base/README.md`、`CLAUDE.md`、`.claude/skills/machopo-{web-platform,soundness}/SKILL.md` 與 `.github/workflows/ci.yml` | `python3 scripts/protocol_overview.py --check`；`python3 scripts/sanity.py docs`；`python3 scripts/sanity_boundary_test.py` |

## 做過的檢查

- **Mutation test（暫存 spec 測完皆已刪除，工作目錄已還原）**：
  - 第 1 段（12 mutants，涵蓋 `bounded.rs` 建構邊界、反序列化預配置夾限、`BoundedWire` 預算與深度、`MaxWireLen` 公式與 `sanity.py` 規則）：初跑抓出 `BoundedVec::try_new` 漏測 `len == MAX_LEN` 精確邊界；補上 `BoundedVec`／`BoundedBigBuffer` 精確邊界測試後重跑 **12 / 12 caught**（0 missed）。
  - 第 2 段（8 mutants，涵蓋 `bad_message.rs` 窮舉表檢查、`ipc/src/data_pipe.rs` 重寫路徑、`protocol` 邊界與 `sanity.py` 檢查）：初跑抓出 `data_pipe::Consumer::read` 未測部分讀取保留剩餘位元組；補上 `partial_read_preserves_remaining_chunk_bytes` 後重跑 **8 / 8 caught**（0 missed）。
- **實作期間發現並修復的回歸**：
  - 全 workspace 測試抓出 `crates/protocol/src/automation.rs` 改寫 `error_to_value()` 時遺漏 `Error.data` 欄位（導致 `shell` 的 `automation_pipe`／`webdriver` 22 支測試失敗）；已改為窮舉結構體解構並補上 `crates/protocol/tests/it/automation.rs` 的 `error_data_is_preserved_in_json` 永久守住。
- **全套靜態檢查與測試（2026-12-13，Windows 11）**：
  - `cargo fmt --check`：通過。
  - `cargo clippy --workspace --all-targets -- -D warnings`：0 warnings。
  - `cargo test --workspace --no-fail-fast`（70 個測試目標，合計 7,273 tests、3 ignored）：初跑除上述 `automation.rs` 回歸外，另遇 2 支既有時序／雜湊壓力波動（`style_resolver::cascade::tests::merge_hot_from_promotes_reused_entries_and_skips_one_shots` 與 `shell` 平行 999 測試下的 CPU 爭搶）；修正 `automation.rs` 後重跑 `cargo test -p protocol`（57 lib + 18 it + 6 compile-fail doctests 全過）、`cargo test -p style_resolver --lib`（26/26 全過）、`cargo test -p shell --test it`（998/999 過，其餘 1 支 `automation_pipe::the_profiler_samples_the_pages_script` 獨立重跑 1/1 通過，22 支先前失敗之 `automation_pipe`／`webdriver` 與 `a_client_not_reading_doesnt_hold_machopo_up` 均通過）。
  - `python3 scripts/sanity.py` 全子命令（`unsafe`、`deps`、`spans`、`boundary`、`tests`、`numerics`、`docs`）：全數通過（`642 docs follow the mechanical rules`）。
  - `python3 scripts/protocol_overview.py --check`：通過（`crates/protocol/MESSAGES.md is up to date`）。
  - Python 檢查腳本測試：`sanity_boundary_test.py` 18/18、`sanity_numerics_test.py` 11/11、`mutate_test.py` 5/5 全部通過。
  - 所有改動與新增檔案均確認為 LF 行尾，且 `Cargo.lock` 僅新增本地 workspace 成員 `protocol_macros`（零新外部依賴）。
