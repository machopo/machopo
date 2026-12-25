# RFC 0266 的進度：Media Source Extensions

<!-- 設計理由寫在 README.md，支撐決定的量測寫在 details.md，目前仍然成立的限制寫在 docs/limitations.md。 -->

開始日期：2026-12-25

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 1a `media`：player 不直接認得檔案的位元組；資料還沒有時收工，有了再被叫回來 | ✅ | 2026-12-25 |
| 1b `media`：推進來的 MP4，切在哪裡都接得下去 | | |
| 1c `media`：一條軌的資料放在記憶體裡：插入、蓋掉、`remove()`、`buffered`、照規範算時間 | | |
| 1d `media`：player 播推進來的：缺口、拖曳、`endOfStream()`、之後又有資料 | | |
| 1e `MediaSource`、`SourceBuffer`、`SourceBufferList`、object URL、事件；接上元素 | | |
| 1f WPT、情境、`about:demo`、整段的檢查 | | |
| 2 WebM、換畫質、額度、直播 | | |
| 3 真的播放器，三個平台的驗證 | | |

## 驗收

| 步驟 | 項目 | 怎麼驗證 |
| --- | --- | --- |
| 1a | 資料還沒有時不佔著 thread、不當成播完；有了就接著播；拖曳之後重新要；剛好在這時候來的不會漏掉 | `cargo test -p media --lib -- what_a_page_gives what_comes_ where_it_is_sent_there what_is_not_there_yet`；`cargo test -p media --lib track_reader` |
| | 檔案的行為不變：多長、量一次就好、回得去哪裡、留幾個位置 | `cargo test -p media --test it player`；`cargo test -p media --lib a_few_places` |

## 做過的檢查

2026-12-25 起，Linux（Fedora 45，x86-64）。

**1a**：

- `cargo test -p media`：單元 110 個、整合 396 個都過；`clippy`（`media`、`renderer`）和 `sanity.py` 都過。
- mutation test 29 個都抓到，其中 12 個是測試卡住、到時限才算。第一輪漏了三個，都補了測試：記住的位置越來越多（兩個），還有量過了還是不知道多長的檔案會一直重量、永遠不播。後面這個旗標本來就在，只是沒有測試守著。
