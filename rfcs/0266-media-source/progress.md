# RFC 0266 的進度：Media Source Extensions

<!-- 設計理由寫在 README.md，支撐決定的量測寫在 details.md，目前仍然成立的限制寫在 docs/limitations.md。 -->

開始日期：2026-12-25

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 1a `media`：player 不直接認得檔案的位元組；資料還沒有時收工，有了再被叫回來 | | |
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

## 做過的檢查

2026-12-25 起，Linux（Fedora 45，x86-64）。
