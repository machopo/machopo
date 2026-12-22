# RFC 0260 的進度：`<audio>` 和播放流程

開始日期：2026-12-22

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 1a `cpal` 的原型：macOS | 進行中 | |
| 1b `cpal` 的原型：Linux | | |
| 1c `cpal` 的原型：Windows | | |
| 1 聲音輸出 | | |
| 2 播得出來（MP3、WAV） | | |
| 3 拖曳和更多格式 | | |
| 4 控制列和速度 | | |
| 5 AAC、Opus | | |

## 驗收

| 項目 | 怎麼驗證 |
| --- | --- |
| 原型的四個條件 | `prototype/README.md` 的指令，三個平台 |

## 做過的檢查

### 1a `cpal` 的原型：macOS

2026-12-22，MacBook Air（Apple Silicon）、macOS 26.7.3，內建喇叭 48 kHz。

- **條件 1（不改裝置）過了**：`play` 播之前、播的時候、之後，`macos_format.swift` 問到的取樣率、physical format、buffer 都一樣。只試過裝置在 48 kHz 時。
- callback 每次 512 個 frame（10.7 ms），4 秒裡最長的間隔也是 10.7 ms；`cpal` 說的延遲固定是 12.9 ms。
- **`cpal` 少算 `stream latency`**：喇叭 556 個 frame（11.6 ms）、麥克風 2,399 個（50 ms），數字是 `macos_format.swift` 問 Core Audio 的。
- **callback 拿鎖會卡死**：原型第一版的主 thread 拿著統計的鎖去問 Core Audio 預設的裝置，callback 在等那把鎖，Core Audio 在等 callback，約 2 秒就整個停住（`sample` 看到兩條 thread 互等）。改成問完才拿鎖。
- **條件 2（時間準）：很穩，準度還分不開喇叭和麥克風**。
  - 照 RFC 的算法（callback 當下加 `cpal` 的延遲），30 秒的 29 聲都錄到，比說的晚 42.2 ms（42.17 到 42.37）。這是喇叭和麥克風兩邊加起來的。
  - 對照：故意晚 30 ms 播，變成 72.29 ms，剛好多 30.06。
  - 兩邊 `cpal` 沒算的 `stream latency` 加起來是 61.6 ms，減掉之後變成早 19.3 ms：系統自己報的延遲至少有一邊報得比實際多，是哪一邊看不出來。麥克風實際晚 22 到 62 ms 時，喇叭這一邊就在 20 ms 以內；要換一個輸出（有線耳機）才分得開。
  - 同一次的 callback 給的時間離直線最多 0.09 ms（喇叭）、0.38 ms（麥克風）。
  - 30 分鐘不漂：在跑。
- **`cpal` 自己的 `playback` 比 RFC 的算法晚 11.65 ms**，正好是一個 buffer 加 safety offset：它把 Core Audio 給的「這段要出去的時間」當成現在，又加了一次。用它自己的時刻會多算。
- 條件 3（換裝置、拔耳機、睡眠）：還沒做。

### 1b `cpal` 的原型：Linux

還沒跑。

### 1c `cpal` 的原型：Windows

還沒跑。
