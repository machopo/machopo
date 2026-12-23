# `media`

renderer 這一側的播放流程（對應 Chromium 的 `media/filters/` 和 `media/renderers/`）：讀檔案、拆成一包一包、解碼、交給聲音的輸出、說現在播到哪裡。不認得元素、文件和請求，所以不用頁面就測得到。

## 播一個檔案：`Player`

```rust
let threads = MediaThreads::new(MAX_MEDIA_THREADS);        // 一個 renderer 一份，所有的 player 共用
let player = Player::new(source, sinks, &threads, Preload::Auto, client);
player.play();
player.position(TimeTicks::now());                         // 秒，照喇叭實際放出來的
player.pause();                                            // 丟掉 player 就是關掉
```

外面接三樣東西，都是介面：

| 介面 | 做什麼 | 誰實作 |
| --- | --- | --- |
| `DataSource` | 給檔案裡任何位置的位元組，還沒來就等；`available` 說從一個位置起不用等的到哪裡；`abort` 讓等著的人馬上拿到錯誤 | 讀回應的那一邊 |
| `AudioSinkFactory`、`AudioSink` | 出聲音：播、暫停、清掉、音量 | `renderer` 的 `AudioOutput`、`AudioStream` |
| `PlayerClient` | 聽 player 說發生了什麼：長度、`Ready`（`readyState` 的後四級）、播完、錯誤 | 元素的那一邊。呼叫時 player 的鎖還拿著，所以不能回頭呼叫 player，排一個 task 就好 |

聲音是輸出來要的：`AudioSink` 向 `AudioSource`（player 自己）要接下來幾個 frame，沒有就先回 `NotYet`，有了再用 `ready` 叫它。

## 只拆和解

```rust
let mut demuxer = media::open(source)?;                    // 看內容認出是什麼檔案，讀到第一個聲音
let track = demuxer.audio();                               // 格式，和有幾個 frame（檔案說的，或照長度猜的）
let mut decoder = media::audio_decoder(track.config)?;
while let Some(packet) = demuxer.next_packet()? {
    decoder.send(&packet)?;
    while let Some(buffer) = decoder.receive()? {          // f32，每個聲道輪流；從第幾個 frame 開始
    }
}
```

- **拖曳**：`demuxer.seek(frame)` 之後叫 `decoder.reset()`，接著的 packet 從那個位置之前一點開始，前面多的由用的人丟掉（MP3 的解碼器要先吃一段才會對）。回 `Sought::About` 的是估的：接下來的時間從估的位置算起。
- **都會等**：資料還沒來時 `DataSource::read` 停在那裡，所以每個檔案在自己的 thread 上跑。要它放手時叫 `DataSource::abort`。
- **時間都是 frame**：從聲音的開頭數，照檔案的取樣率。編碼器在前後多補的那些不算，解碼器會拿掉。
- **`Error`**：`Read` 是資料來不了（不要了，或斷線），`NotSupported` 是播不了的檔案，`Malformed` 是壞掉的。出錯之後那個 demuxer 或 decoder 就不能再用。

## player 怎麼運作

- **三條 thread 碰到同一個 player**：頁面的（播、暫停、問位置）、它的 `Media`（讀和解碼）、聲音的（拿走解好的、說什麼時候聽得到）。共用的狀態在一把鎖後面，讀檔案、解碼和叫 `ready` 時都不拿著它。
- **`Media` thread 有事做才有**（`MediaThreads`）：先解好一些（在播的 2 秒，暫停中的 0.5 秒，`Preload::Metadata` 只要第一段，有了就說 `Ready::Enough`），夠了就收掉，剩一半時再開。一個 renderer 最多 `MAX_MEDIA_THREADS` 條，超過的排隊，在播的先。
- **有 200 ms 才開始出聲**，中途斷掉之後也一樣，不然馬上又會斷。檔案已經到底時不用等。
- **位置照輸出說的算**（`AudioClock`）：「第幾個 frame 在什麼時候出來」，前後的照取樣率推。它說的時候那個 frame 多半還沒出來，所以要能往前推。不超過給出去的，也不往回走。暫停時停在當下，聲音實際停的地方晚一點點，接著播時從那裡開始，不會重複也不會漏。
- **暫停之後把輸出關掉**，要播時再開，所以開著的不會比在播的多。從中間開始的會淡入。
- **沒有人聽得到時時間照走**（輸出滿了、開不了、通道斷了）：`Media` thread 留著，照系統的時鐘丟掉該播過的，照樣會播完。輸出有位置時，從那時的位置接著出聲。它一直佔著一條 thread；那條在等檔案時，由問位置的人發現聲音用完了，所以播的時候要定時問（元素的 `timeupdate` 本來就會）。
- **少掉的聲音補靜音，重複的只播一次**（`TrackReader`）。一次最多補 4,096 個 frame，壞檔案說中間空了很久時不會一次配一大塊。
- **猜的長度不準時**，讀到底之後用 `PlayerEvent::Duration` 再說一次。

## 拆和解怎麼運作

- **`Demuxer` 和 `AudioDecoder` 是自己的介面**：解碼的都是 Symphonia（`symphonia_decoder`），拆檔案的 WAV 是 Symphonia（`symphonia_demuxer`），MP3 是自己的（`mp3_demuxer`、`mp3_frame`）。同一種檔案可以換解碼器，也可以換拆檔案的。
- **認檔案看開頭 4 個位元組**：認不得的當成 MP3，在前 64 KiB 找得到連續兩個同一種的 frame 才算（和 FFmpeg 一樣），找不到就是播不了的檔案。
- **MP3 自己拆是為了拖曳**：檔案裡沒有寫時間，Symphonia 只會照比例跳，或從頭讀過去。
  - 從頭讀過的部分（播過的，和拖曳時順著已經下載好的走過的）每一秒記一個位置，在裡面拖曳是準的。記滿 65,536 個時隔一個丟一個，之後每兩秒記一個。
  - 沒讀過的用估的：開頭的 Xing 或 VBRI 有對照表就用它，沒有就照比例，從讀過的地方算到檔案的最後。估完之後從那裡讀過的也記著，往回拖時同一個時間是同一個聲音。
  - 不知道檔案多長、也沒有對照表時沒得估，從讀過的地方一路讀過去。
  - 開頭寫的大小和檔案差超過十六分之一時，它說的長度和對照表都不算：是接起來的好幾個檔案，或被剪掉了一段。
- **`Bytes` 讓拆檔案的直接看檔案裡的位元組**：往前看一點再回來（64 KiB 以內）不會跟來源要第二次。
- **壞掉的一包沒有聲音，後面的照播**，位置不變：`AudioBuffer::start` 會跳過那一段，由用的人補靜音。檔案被截斷時，播到斷掉的地方就結束。
- **Symphonia 遇到壞檔案可能 panic**，所以呼叫它的地方都接住（`or_malformed`），當成檔案壞掉。
- **來源壞了要自己記**（`Failure`）：打開檔案時，Symphonia 會把讀取的錯誤說成「認不得的格式」，原因要看我們記的。來源失敗一次之後就要一直失敗：Symphonia 會略過有些讀取的錯誤，再讀一次時才會發現。
- **Symphonia 讀標題的功能不要打開**（`symphonia` 的 `id3v1`、`ape` 這些 feature）：打開的話，它開每個檔案都先去最後面找，網路上的檔案要多一個請求。
- **ID3v2 自己跳過**（`id3`）：裡面是標題和封面圖片，用不到；給 Symphonia 讀的話，圖片會整張留在記憶體，標籤太長時（超過 1 MB）也找不到後面的聲音。
- **長度**：檔案有說就用它的。沒說時，PCM 用位元組數算；MP3 先看 16 個 frame，用平均的大小推（位元率一直變的檔案會不準）。伺服器沒說檔案多長時就不知道。

## `canPlayType` 的表

在 `mime`，和 Chromium 的 `media::MimeUtil` 一樣。加一種格式時，`Cargo.toml` 的 `symphonia` 的 feature、`AudioCodec`、這張表和測試一起改。

## 測試

`cargo test -p media`。測試用的 MP3 和 `ffmpeg` 解出來的樣子在 `tests/data/`（怎麼做的見那裡的 README）；WAV 由測試自己組。`broken.rs` 把檔案剪短、改掉幾個位元組，確認不會 panic 也不會卡住，拖曳也是。`mp3_frames.rs` 自己做出每一種版本、位元率、聲道的 frame，逐個 packet 和 Symphonia 從頭拆的比；`mp3_seek.rs` 看拖曳之後的聲音和從頭解的是不是一樣，估的差多少。`player.rs` 用測試自己的喇叭和檔案（`speaker.rs`）：檔案的每個 sample 是它的編號，所以看拿到的聲音就知道是從哪裡來的；什麼時候聽得到由測試說，不用真的等。
