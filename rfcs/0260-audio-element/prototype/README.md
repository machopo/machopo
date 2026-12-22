# `cpal` 的原型（不合併）

RFC 0260 第 1 段開始前要回答的四件事，看 `cpal` 0.18.2 能不能用。獨立的 Cargo 專案，不在 machopo 的 workspace 裡。結果寫在 `../progress.md`。

**要先準備的**：

- Linux：ALSA 的開發套件（Debian、Ubuntu 是 `libasound2-dev`，Fedora 是 `alsa-lib-devel`）和 `pkg-config`。不用 `libpulse-dev`。
- Linux 上每個指令都加 `--buffer 512`：不指定時 PulseAudio 的延遲是 2 秒。macOS 上不要加，它改的是整個裝置的設定。
- 麥克風有實體開關的（Framework 在螢幕上緣）要打開。關著時 `latency` 說「it is muted, or switched off」。
- Windows：「設定 → 隱私權與安全性 → 麥克風」要允許傳統型應用程式使用麥克風。
- 要有喇叭和麥克風，音量開到聽得到。沒有麥克風的只能跑 `devices` 和 `play`。
- 量喇叭實際晚多少時，喇叭要是有線的或內建的，麥克風要是有線的：無線的傳輸時間會蓋掉要量的，MacBook Air 的內建麥克風自己也晚了 30 ms。同一支 USB 麥克風可以輪流插在三台上，比較好比。沒有內建喇叭的用有線耳機貼著麥克風，插在電腦的耳機孔；不要插在麥克風的耳機孔，它會直接播出麥克風收到的聲音。

**在 Linux 和 Windows 上照這個順序跑**（macOS 另外有條件 1）：`devices`、`latency` 的三個、`play`；Linux 再加條件 4。把每個指令印出來的整段貼進 `../progress.md` 的 1b（Linux）或 1c（Windows），連同日期、機器、系統版本、Linux 的音效服務（`pactl info` 的 Server Name），還有耳朵聽到的：有沒有斷、有沒有雜音。這兩台只動 `progress.md` 自己的那一節。

30 分鐘的那個跑的時候不要睡眠、不要換裝置。錄音只留每聲「嗒」前後約半秒，只在記憶體裡。

在這個資料夾裡跑：

| 條件 | 指令 | 看什麼 |
| --- | --- | --- |
| 先看裝置 | `cargo run --release -- devices` | 用的是哪個 host（Linux 應該是 PulseAudio）、哪個裝置 |
| 1 不改裝置（只有 macOS） | `play` 之前、播的時候、之後各跑一次 `swift macos_format.swift` | 三次一樣 |
| 2 時間準 | `cargo run --release -- latency --seconds 60` | 「heard later than said」 |
| 2 的對照 | `cargo run --release -- latency --seconds 20 --late-ms 30` | 上面的數字要剛好多 30 |
| 2 不漂 | `cargo run --release -- latency --seconds 1800 --every 10` | 「drift」：前 5 分鐘推算的和整段的。不用麥克風：錄送去裝置的訊號就可以（Linux 加 `--buffer 512 --input "Monitor of"`），音量用 `--volume 0.05` |
| 3 換裝置 | `cargo run --release -- play --seconds 180`，播的時候換預設的裝置、插拔耳機、睡眠再醒來 | 聲音有沒有繼續；`SILENT`、`DeviceChanged`、`opening` 出現在哪 |
| 4 和別的程式同時出聲（Linux） | 先用別的程式放音樂，再跑 `play` | 兩邊都聽得到 |

`latency --input 名稱`、`--output 名稱` 用名稱裡有那幾個字的裝置錄音、放音，不用改系統的預設。Linux 上先用 `--input "Monitor of"`（送去喇叭的數位訊號）跑一次，連同 `--late-ms 30` 的對照，確認量法本身是對的。Windows 上把 `--input` 和 `--output` 都給同一個輸出裝置的名稱（不要是麥克風也有的名稱），錄的就是送去那個裝置的數位訊號（loopback）；結果看 `cpal's timestamps` 那一行，其他兩行有輸入那一邊的誤差，最多 10 ms。

Windows 上換預設裝置時 `cpal` 回報 `StreamInvalidated`，`play` 照著重開。加 `--keep` 不重開，看系統會不會自己接過去。兩種都跑。

`latency` 每秒放一個很短的「嗒」，用同一台機器的麥克風錄回來，比 `cpal` 說的時間和錄到的時間。量到的是喇叭和麥克風兩邊的誤差加起來，再加上聲音走過去的時間（1 公尺約 3 ms）。

- **now + delay, on the line**：RFC 打算用的算法（callback 當下的時間加上 `cpal` 說的延遲），照整段的直線算。
- **now + delay, one callback**：同上，只看那一次 callback。
- **cpal's timestamps**：直接用 `cpal` 給的時刻。

`latency` 分不開喇叭和麥克風各差多少，所以用有線的 USB 麥克風（`--input` 給它的名稱）。macOS 上只有內建麥克風時，用按鍵聲單獨量它：

```
swiftc -O macos_keys.swift -o /tmp/macos_keys
/tmp/macos_keys | cargo run --release -- keys
```

跳出來的視窗會請你按 20 次鍵；鍵盤的時間戳和錄到的聲音差多少，加上鍵盤自己回報的延遲（不知道多少，可能有 10 ms 上下），再減掉接點接通到按到底出聲的幾 ms，就是麥克風晚多少。按的節拍不重要，每一下只和自己的時間戳比。`latency` 的數字減掉它，剩下的是喇叭的，所以得到的大約是喇叭的上限，不是準確的值。先用 `latency --say | grep --line-buffered '^key'` 接到 `keys`，確認兩個量法對同一個「嗒」說的一樣。

macOS 上 `cpal` 沒有把裝置的 `stream latency` 算進去，兩邊都是；`macos_format.swift` 印得出來，要自己減掉。
