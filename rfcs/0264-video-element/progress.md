# RFC 0264 的進度：`<video>`

<!-- 設計理由寫在 README.md，支撐決定的量測寫在 details.md，目前仍然成立的限制寫在 docs/limitations.md。 -->

開始日期：2026-12-24

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 1a `media`：拆 MP4 的影像；兩條軌的封包照檔案裡的順序拿 | 進行中 | |
| 1b `media`：下載先準備 10 秒；快取同時留著兩個位置附近的資料 | | |
| 1c `media`：影像的解碼器用問的，給硬體解碼留的六件；FFmpeg 的 thread 數和色彩；行為像硬體的假解碼器。做完先 push，RFC 0265 那邊對一次 | | |
| 1d `media`：player 播影像：影像的 thread、對時、拖曳、`loop`、改速度、解不過來的時候 | | |
| 1e `renderer`：把畫面交給 Viz；元素要知道的事件 | | |
| 1f `HTMLVideoElement`：大小、`object-fit`、`Layer::Video`、`resize`、旋轉 | | |
| 1g 請求的 destination `video`、換下一個 `<source>`、`canPlayType`、靜音的自動播放 | | |
| 1h WPT、情境、`about:demo`、整段的檢查 | | |
| 2 WebM，和省著用 | | |
| 3 控制列、`poster`、全螢幕 | | |
| 4 script 拿得到畫面 | | |

## 驗收

| 項目 | 怎麼驗證 |
| --- | --- |

## 做過的檢查
