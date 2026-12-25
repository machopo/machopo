# RFC 0266 的進度：Media Source Extensions

<!-- 設計理由寫在 README.md，支撐決定的量測寫在 details.md，目前仍然成立的限制寫在 docs/limitations.md。 -->

開始日期：2026-12-25

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 1a `media`：player 不直接認得檔案的位元組；資料還沒有時收工，有了再被叫回來 | ✅ | 2026-12-25 |
| 1b `media`：推進來的 MP4，切在哪裡都接得下去 | ✅ | 2026-12-25 |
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
| 1b | 分段的 MP4 切成 1、2、7、100、1,000 個位元組或整份給，結果都一樣，也和開檔案的一樣；一張到齊了就出來，不要的不留著 | `cargo test -p media --lib mp4_stream_parser`；`cargo test -p media --lib stream_parser` |
| | 不是 MP4、不支援的、寫錯的當場說；任意弄壞的不會 panic | `cargo test -p media --lib -- what_is_not_as_it_should_be what_is_broken` |
| | 還沒有聲音就知道取樣率和聲道數（AAC 的 SBR、PS，MP3）；H.264 從哪一張解得起 | `cargo test -p media --lib -- aac mp3_is whether_a_decoder_can_start`；`cargo test -p media --test it one_channel` |

## 做過的檢查

2026-12-25 起，Linux（Fedora 45，x86-64）。

**1a**：

- `cargo test -p media`：單元 110 個、整合 396 個都過；`clippy`（`media`、`renderer`）和 `sanity.py` 都過。
- mutation test 29 個都抓到，其中 12 個是測試卡住、到時限才算。第一輪漏了三個，都補了測試：記住的位置越來越多（兩個），還有量過了還是不知道多長的檔案會一直重量、永遠不播。後面這個旗標本來就在，只是沒有測試守著。

**1b**：

- `cargo test -p media`：單元 133 個、整合 397 個都過；`clippy` 和 `sanity.py` 都過。整合測試有一個在 1b 的 commit 裡是失敗的（`a_decoder_of_something_else_says_so`：它要一聲道的 MP3 說成兩聲道時是錯誤，這正是 1b 改掉的；改了之後沒有再跑整套），下一個 commit 才改用三聲道。
- mutation test 79 個都抓到。第一輪漏了 10 個：三個是把不要的位元組白留著，五個是測試檔案裡沒有的情況（跨過兩個盒子的樣本、空的樣本、聲音說自己不是 key、先空一段的 edit list、說自己在檔案哪裡的 fragment），都補了測試；兩個的測試在另一個 binary，那一輪沒有跑到。
- Chromium 的 MSE 不收 MP4 裡的 MP3，這裡收：沒有 `audio/mpeg` 時 hls.js 就是這樣包的。
