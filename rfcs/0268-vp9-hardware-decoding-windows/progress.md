# RFC 0268 的進度：Windows 的 VP9 硬體解碼

<!-- 設計理由寫在 README.md，支撐決定的查證和量測寫在 details.md，目前仍然成立的限制寫在 docs/limitations.md。 -->

開始日期：2026-12-25

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 1 訊息說得出格式：`Create` 帶格式，工廠和擋驅動的清單照格式回答 | ✅ | 2026-12-25 |
| 2 接上 VP9：fork 的 release、中途換大小、renderer 開始送、樣本、在顯示卡上試、收尾 | ⬜ | |

第 2 段用 `grempreg` 的 `machopo-v9.1-3`，2026-12-25 發布了。

## 驗收

| 項目 | 怎麼驗證 |
| --- | --- |
| 兩種格式的 `Create` 都送得過去，不認得的格式收不進來 | `cargo test -p protocol --test it boundary::` |
| renderer 說的是那部影片的格式；VP9 還不試 | `cargo test -p renderer --lib video_decoder` |
| 顯示卡只對一種格式會出錯時，另一種照樣用；上限數的是兩種格式的解碼器 | `cargo test -p viz --lib video_decoders` |
| Intel 的四條，每個範圍的兩端和外面一個；別家同樣的編號不算；H.264 會出錯的，VP9 也不用 | `cargo test -p viz --lib gpu_driver` |
| 真的解碼器還不收 VP9 | `cargo test -p viz --lib d3d12_video_decoder`；macOS 上 `cargo test -p viz --lib video_toolbox_video_decoder` |
| 測試用的解碼器兩種格式都解得出來 | `cargo test -p viz --lib test_decoder` |

## 做過的檢查

### 第 1 段（2026-12-25，Windows 11）

都沒有用顯示卡解碼：播放的行為沒有變，VP9 還到不了解碼器。做到一半時 RFC 0267 的第 1、2 段進了 `main`，接到 `6bc29bbd` 上之後，它的 `VideoToolboxDecoders` 也照格式回答（VP9 先說不收），測試再全部跑一次。

| 跑了什麼 | 結果 |
| --- | --- |
| `cargo test --workspace` 的每個執行檔，三個同時（兩個 proc macro 的 crate 和 doc test 另外用 cargo 跑） | 10,236 個通過、0 個失敗、10 個照設計跳過；另外的 38 個通過。接到新的 `main` 之前的那次有 1 個失敗（「不穩定的測試」） |
| `cargo clippy --workspace --all-targets -- -D warnings`、`cargo fmt --check`、`sanity.py` 的八項、`protocol_overview.py --check` | 都過 |
| macOS arm64 和 Linux x86-64 的型別，在 Windows 上查的（`cargo clippy --target`；`protocol`、`viz`，連測試） | 都過；`renderer`、`browser`、`shell` 要那個平台的編譯器，沒有查。macOS 的 `there_are_no_decoders_of_vp9` 只編過，沒有跑過 |
| `python3 scripts/test.py browser fuzz --side-by-side`，五個各 5 分鐘 | 沒有失敗：`renderer_message` 86,787 次、`compromised_renderer` 31,333 次、`gpu_message` 137,532 次、`renderer_to_gpu` 154,287 次、`gpu_to_renderer` 100,096 次 |
| `python3 scripts/test.py boundary`，再 `--explore 20` | 84 個情境和 20 個新的 seed 都和預期一樣（接到新的 `main` 之前；fuzz 也是） |
| `python3 scripts/test.py mutate rfcs/0268-vp9-hardware-decoding-windows/mutations-1.toml` | 27 條都抓到；接到新的 `main` 之後，`viz` 裡解碼器的 4 條再跑一次，也都抓到 |

**mutation test 弄壞的**：清單的四條，每個範圍的兩端各少一個、各多一個，換成別家的卡也算；VP9 的清單拿去擋 H.264、整份不算、或 H.264 的清單對 VP9 不算（`gpu_driver_bug_list` 的兩個表）；真的解碼器問清單時一律說 H.264、收下 VP9（`d3d12_video_decoder`）；`Create` 說 VP9 卻照 H.264 問還有沒有位子（`a_driver_may_go_wrong_with_one_codec_alone`）；測試用的解碼器把 VP9 當成 H.264（`tracks_of_either_codec_are_decoded`）；renderer 送的一律是 H.264、`<video>` 的 H.264 說成 VP9、VP9 也去試（renderer 的 `video_decoder` 的測試）。

**不穩定的測試**：`shell` 的 `script::child_frames_go_in_the_tree_order_of_their_iframes`，得到空的記錄。它要了三個 `requestAnimationFrame` 之後，100 ms 就交出記錄，電腦忙的時候那個 frame 還沒有畫。單獨跑 30 次都過；64 份同時各跑 6 次，384 次有 221 次失敗，其中 219 次是一樣的空記錄，2 次是等不到結果。和這一段無關，`main` 上就是這樣，沒有改：要改成三個都記下了才交。
