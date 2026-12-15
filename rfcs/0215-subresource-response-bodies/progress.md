# RFC 0215 的進度：子資源的回應

開始日期：2026-12-15

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 1a 模型；`net` 的「讀到結尾或門檻」 | ✅ | 2026-12-15 |
| 1b 協定、Browser、renderer 的 IO thread 收齊和上限（非同步的載入） | 還沒開始 | |
| 1c `bench.py ipc` 的 `small-scripts`、`medium-scripts`，量門檻 | 還沒開始 | |
| 2 同步的等待、worker 的主 script | 還沒開始 | |
| 3 `blob:`、beacon、兩個分頁的基準 case 和驗收 | 還沒開始 | |

## 驗收

| 項目 | 怎麼驗證 |
| --- | --- |
| 模型成立，每一部分拿掉都找得到反例 | `python3 scripts/test.py tla --crate protocol` |
| `net` 的「讀到結尾或門檻」：pipe 的容量以內整個交出、之後什麼都不說；剛好等於容量也整個交出；多一個 byte 就交出剛好容量的開頭和 pipe；其餘的沒人讀就在 network service 等著；容量以內的整個 body、超過的只有開頭記在預算上，交出去就還；超過預算、沒有回應、容量以內就失敗的都整個交出失敗；開頭之後才失敗的在結束裡說；放掉 pipe、取消、在轉址等 | `cargo test -p net --test it buffered::` |

## 做過的檢查

每一步一段：日期和平台；新的測試；mutation test（弄壞了什麼、哪個測試失敗、沒抓到的和原因）；視窗裡的手動確認；找到的 bug；不穩定的測試；跑過的檢查和測試數字。

### 1a（2026-12-15，Linux：Fedora 45，Ryzen AI 9 HX 370，24 核、62 GiB，Rust 1.99.0）

做了什麼：
- `net`：`NetworkContext::load_buffered` 和 `BufferedLoaderClient`（`on_receive_redirect`、`on_whole`、`on_receive_response(head, first, rest)`、`on_complete`）。讀 body 的是新的 `buffered.rs`：`fill` 讀到結尾或超過 `BODY_PIPE_CAPACITY`，超過的那一段在容量的地方切開（`Bytes::split_off`，不複製），所以 Browser 留的剛好不超過容量；`pump` 是原本 `stream_body` 寫 pipe 的迴圈，搬過來兩條路共用。讀到的開頭照 `fetch_with_options` 記在預算上：整個的交出去之後還，開頭交出去就還，pipe 裡的和串流的載入一樣不記。還沒有人用它，頁面看到的行為不變。
- 模型：`crates/protocol/tla/Bodies.tla`，`check.py` 加上它的兩個規模和九個 mutation。開頭記著 `net` 的 `buffered.rs`；Browser 和 renderer 收齊的檔案 1b 寫好時加上。
- 模型找到一個設計上要改的地方，寫進 `README.md` 的第 1 段的「Browser」：已經送出開頭的載入被取消時，Browser 照 A1 的規則什麼都不說，IO thread 表裡那一筆會一直等。改成送失敗（1b 做）。

模型（`test.py tla --crate protocol`）：
- 不拿掉任何部分：一個載入、門檻 1、body 最長 4、pipe 容量 1、上限 2 時 506 個狀態，兩個載入、body 最長 3 時 120,527 個，都成立；另外用兩個載入、門檻 2、body 最長 4、容量 2、上限 3 跑了一次（178,394 個狀態，2 秒），也成立，這個規模沒有放進 `check.py`（`limit_keeps_pipe` 在它上面找不到反例：body 剛好寫完，寫不會卡住）。
- 九個 mutation 在兩個規模上都給出預期的反例（`limit_keeps_pipe` 的第二個規模用 body 最長 4）。看過 `forget_started` 的反例：送出請求、放棄、Browser 讀滿門檻送出開頭、收到取消（什麼都不說、pipe 結束）、開頭到了 IO thread，之後沒有東西會讓那一筆離開。

新的測試：`net` 的 `tests/it/buffered.rs` 15 個。

mutation test（`mutants-1a.toml`，12 條，都抓到；`test.py mutate` 只報 `buffered::` 有測試失敗，括號裡是針對那一條寫的測試，沒有逐條確認失敗的是哪一個）：超過的那一段沒有切開（`a_body_past_a_pipe_comes_as_its_first_part_and_a_pipe`）；多留一個 byte 才交出（同上）；剛好等於容量也當成超過（`a_body_of_a_whole_pipe_comes_whole`）；容量以內的失敗當成結尾（`a_short_body_that_fails_fails_whole`）；超過預算照樣讀（`a_body_past_its_budget_fails_whole`）；沒記在預算上（`a_body_within_a_pipe_is_charged_until_it_is_told`）；整個的回應沒有設 `response_end`（第一次沒抓到：`a_body_within_a_pipe_comes_whole_and_nothing_more` 只比 `response_end >= receive_headers_end`，`http` 先把 `response_end` 設成 head 到的時間，所以照樣成立；補了 `a_whole_body_is_timed_to_its_end`，body 比 head 晚 150 ms）；本機的 scheme 沒有把 head 的時間設成結尾（`a_local_scheme_is_timed_whole`，同時補的）；超過的那一段沒寫進 pipe（`a_body_past_a_pipe_comes_as_its_first_part_and_a_pipe`）；整個的在交出之前就還預算（`a_body_within_a_pipe_is_charged_until_it_is_told`）；開頭的預算留到 pipe 寫完（`a_long_body_is_charged_its_first_part_until_it_is_told`，等滿 30 秒）；轉址不等（`a_load_that_waits_at_a_redirect_goes_on_when_told`）。

跑過的檢查：`cargo test -p net`（224 個整合測試、190 個單元測試）；`cargo clippy -p net --all-targets -- -D warnings`；`cargo fmt --check`；`sanity.py` 的 `deps`、`spans`、`boundary`、`unsafe`、`tests`、`numerics`、`docs`、`tla`。
