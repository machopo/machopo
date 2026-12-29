# `media`

renderer 這一側的播放流程（對應 Chromium 的 `media/filters/` 和 `media/renderers/`）：讀檔案、拆成一包一包、解碼、交給聲音的輸出、說現在播到哪裡。不認得元素、文件和請求，所以不用頁面就測得到。

## 播一個檔案：`Player`

```rust
let threads = MediaThreads::new(MAX_MEDIA_THREADS);        // 一個 renderer 一份，所有的 player 共用
let player = Player::new(source, sinks, video, &threads, Preload::Auto, client); // `video` 是 `None` 就只播聲音
player.play();
player.position(TimeTicks::now());                         // 秒，照喇叭實際放出來的
player.seek(12.5);                                         // 從那裡接著播
player.reach();                                            // 從哪裡到哪裡可以跳，和讀到哪裡
player.loaded();                                           // 又來了一些：檔案可能全部來了，不知道多長的再看一次；網頁給的就接著讀
player.set_loop(true);                                     // 到了結尾接著播開頭，中間沒有空隙
player.set_playback_rate(1.5, true);                       // 從現在起快一半，音調不變
player.picture(TimeTicks::now());                          // 現在這一張、它在檔案的什麼時間、照時鐘什麼時候出現：給 script
player.pause();                                            // 丟掉 player 就是關掉
```

外面接的都是介面：

| 介面 | 做什麼 | 誰實作 |
| --- | --- | --- |
| `DataSource` | 給檔案裡任何位置的位元組，還沒來就等；`available` 說從一個位置起不用等的到哪裡；`can_jump` 說能不能直接讀別的地方，不用先等前面的全部（`Jumps`：能、不能、試了才知道）；`kept_from` 說不知道多長的檔案開頭丟到哪裡了；`set_byte_rate` 是 player 告訴它播一秒平均要讀多少（在播、或 `Preload::Auto` 時才說）；`interrupt` 讓等著的人先放手，去做別的；`abort` 是不要了 | `Download`（下面） |
| `AudioSinkFactory`、`AudioSink` | 出聲音：播、暫停、清掉、音量 | `renderer` 的 `AudioOutput`、`AudioStream` |
| `VideoSinkFactory`、`VideoSink`（`VideoOutput`） | 出畫面：`show` 說現在是哪一張、接下來各在什麼時間，每次都換掉之前說的全部；空的是留在現在這一張。它說畫面不見了（`VideoEvent::Lost`）時會重說一次。在不在螢幕上由它說（`VideoEvent::Visible`），沒說過就是不在；哪一張上了螢幕也是（`VideoEvent::Shown`） | `renderer` 的 `VideoOutput`、`Pictures` |
| `VideoDecoderFactory`（也在 `VideoOutput` 裡，幾個都可以，也可以沒有） | `decoders` 是先試的解碼器，照順序，例如顯示卡的；建不出來、中途不行了就換下一個，最後是 `own`，這個 process 裡的 | `renderer` 的 `GpuVideoDecoders::factories`（GPU process 裡的），`own` 是 `media::OwnVideoDecoders`；測試的是 `tests/it/hardware.rs` |
| `PlayerClient` | 聽 player 說發生了什麼：長度、`Ready`（`readyState` 的後四級）、播完、錯誤。每件事都帶著那之前 `seek` 過幾次：和元素自己數的不一樣，就是跳之前的事 | 元素的那一邊。呼叫時 player 的鎖還拿著，所以不能回頭呼叫 player，排一個 task 就好 |

聲音是輸出來要的：`AudioSink` 向 `AudioSource`（player 自己）要接下來幾個 frame，沒有就先回 `NotYet`，有了再用 `ready` 叫它。

## 下載一個檔案：`Download`

```rust
let budget = Arc::new(Budget::new(MAX_KEPT));              // 一個 renderer 一份
let download = Download::new(FileInfo { len, local }, &budget, client);
download.respond(pipe, 0, ranges);                         // 第一個回應來了：從第 0 個位元組起
// client 聽到 DownloadEvent::Wanted 之後：
if let Some(from) = download.next_request() {              // 前一個請求不要了，從 from 起再要一次
    // 送出去；回應來了叫 respond，沒有回應、或不是同一個檔案就叫 end(false)
}
download.end(complete);                                    // 回應結束了：全部來了，還是斷掉
```

它是一個 `DataSource`，決定要下載哪裡、留著哪些；請求由用的人送，回應是不是同一個檔案也由用的人看（`renderer` 的 `media_player`）。

- **同一時間最多一個請求**。照順序拿，前面夠了就停：player 說了播一秒要讀多少時是 10 秒份（最少 2 MiB、最多 50 MiB），沒說時是 2 MiB。資料留在 pipe 裡，伺服器跟著停下來。連線開著時每讀掉 256 KiB 再拿一次，不讓伺服器以為沒有人要了（Apache 和 nginx 預設 60 秒就斷）。
- **`let_go` 把連線讓給別人**：夠了、而且知道之後要得回來（`Ranges::Yes`，也知道多長）才放，回 `true` 時由用的人取消請求。放掉之後剩一半才再要。用的人等 player 說 `Ready::Enough` 才問：在那之前 player 可能還沒說播一秒要讀多少，2 MiB 就放掉的話馬上又要一次。
- **要讀的地方還沒來時**，差 256 KiB 以內就等，更遠的才另外要。不超過 2 MiB 的檔案、這台電腦裡 25 MiB 以下的（`FileInfo::local`；頁面可能早就把 `blob:` 的網址收回了）、伺服器給不了一段的（`Ranges::No`），多遠都等。所以短的檔案一定只有一個請求。
- **輪流讀兩個位置的檔案**（影像全部在聲音前面的）：兩個位置附近的都留著，請求一次替一個位置拿，拿夠了，另一個也剩不到一半時才換過去。另一個位置什麼都沒有時不等它拿夠：第一次讀到的地方馬上換，來回的兩個位置至少拿到 256 KiB 才換，不然每讀一包就要一個新的請求。`interrupt` 之後（跳到別的地方）讀的第一個位置馬上換。
- **斷掉了就從那裡再要**，每次至少要多來一個位元組，不然就是 `ReadError::Network`。不知道檔案多長的不能再要。
- **留著的**（`file_cache`）：25 MiB 以下的整個留著，合計最多 `MAX_KEPT`；更長的、或合計滿了之後才來的，留每個位置前後各這麼多（和先下載的一樣多），離得最遠的先丟。一塊 64 KiB，每塊從頭開始留。
- **`client` 在鎖裡面被叫**，不能回頭呼叫 `Download`，排一個 task 就好。

## 播網頁一段一段給的：`ChunkDemuxer`

```rust
let chunks = ChunkDemuxer::new();                          // 一個 `MediaSource` 一份，clone 出來的是同一個
let player = Player::of_chunks(chunks.clone(), sinks, video, &threads, client);
let mut buffer = chunks.add("video/mp4", "avc1.4d401e, mp4a.40.2")?; // 一個 `SourceBuffer`；丟掉就是拿走它的軌
buffer.push(data);                                         // 只是交進去，切在哪裡都可以
while buffer.parse()? {                                    // 一次拆約 1 MB（不到 1 ms），還有就回 `true`
    player.loaded();                                       // 每拆完一次都要說
}
buffer.remove(0.0, 10.0);                                  // 秒
chunks.end_of_stream();                                    // 沒有了：player 播到底就結束
player.loaded();
chunks.reopen();                                           // 又有了；接著給，再說一次 `loaded`
```

網頁那一邊（`MediaSource`、事件、`readyState`）不在這裡，這裡是資料：拆開（`StreamParser`：`mp4_stream_parser`、`webm_stream_parser`）、算時間（`frame_processor`）、一條軌一份地排好（`source_buffer_stream`），`TrackReader` 像讀檔案一樣讀它。

- **player 不等它**：讀檔案時 `DataSource::read` 停在那裡等，這裡是「還沒有」（`Read::NotYet`），`Media` thread 就收掉，不佔著。所以有新的東西、說結束了、又打開了、少了一個 `SourceBufferState`，都要叫 `player.loaded()`，不叫就不會接著播。
- **一把鎖**：頁面的 thread 放進去一張、player 拿走一包，各拿著它幾微秒；拆位元組時不拿著。
- **每一個都說了自己有什麼（init segment）之後才知道要播什麼**，那之後不能再加（`AddError::TooMany`）。聲音和影像各用第一個有的。有什麼要和 `add` 時的 `codecs` 說的一樣；之後再來的也是，要換編碼先叫 `change_type`（那之後要從 init segment 給起，一樣有聲音、有影像的才行）。
- **播到一半可以換**：後面的 init segment 可以是別的大小、位元率、取樣率、聲道數，之後給的就照它解。每一組記得自己是哪一份的，所以蓋掉一部分、跳回去都對。讀的時候先說一次換成什麼（`Packet::AudioConfig`、`Packet::VideoConfig`），解碼器把手上的都交出來之後才換一個新的；換過去的那一個解不了是錯誤。畫面換了大小，在看到那一張時說 `PlayerEvent::Resized`。
- **聲音一律用兩個聲道、第一份的取樣率播**（低於 44.1 kHz 的用 48 kHz；`Demuxer::played_at`，`audio_converter`）：喇叭開好之後不用跟著換，換的地方也不會斷。檔案不會中途換，照原來的樣子播。
- **中間有缺口時停在那裡**，不補靜音（跟在後面不到兩張遠的不算缺口），有了再接著播。新的一段從舊的中間開始時，會連帶蓋掉幾張比它早播、但是解碼要靠後面的：那也不算缺口，上一張多顯示一下。兩條軌裡有一條還缺，另一條也只播到那裡。
- **拿走了一個 `SourceBufferState`**，剩下的那一條照播：沒有聲音的補靜音，沒有影像的留在最後一張。
- **播到底之後**又打開（`reopen`）、後面又有了，就從底接著播，不用重新開始；還沒播到底時也一樣。
- **跳到還沒有的地方**可以，等那裡有了才說 `Ready`。
- **player 不說多長**（`PlayerEvent::Duration`，`Metadata` 裡也是 `None`）：那是網頁決定的（`ChunkDemuxer::set_duration`）。循環時也不自己接回開頭（網頁可能把開頭拿掉了），照樣說 `Ended`，由用的人跳回去。
- **蓋掉正在播的**：從新的那些的下一張 key frame 接，之前播過的只解不顯示。
- **出錯之後**先 `reset()` 才能再給；那之前拆好的留著。
- **WebM 的一張多長**，block 不一定說：Opus、Vorbis 看封包，其他的看 `BlockDuration`、軌的 `DefaultDuration`，再不然等同一條軌的下一張來了才知道，所以那一張會晚一點出來。一個 cluster 的最後一張用猜的（`CodedFrame::is_len_guessed`，照之前最長的一張），寧可太長也不要有缺口；因為是猜的，不會蓋掉後面已經有的。
- **WebM 的時間只要求同一條軌的不往回走**：FFmpeg 做的檔案裡，聲音和影像之間會差 1 ms（Chromium 不收這種，Firefox 收）。
- **記憶體有上限**：一條軌的影像 150 MiB、聲音 12 MiB（和 Chromium 的桌面版一樣），每一張的時間、大小那些資料也算在裡面。給之前先 `make_room(多少, 現在播到哪裡)`：不夠就先丟播過的，再從最後面往前丟；播放位置到讀到的地方，還有最後給的那一組不丟。這樣還不夠就回答 `false`，網頁要自己 `remove()`。一份都還沒有時，一次給多少都收。一組只有整組丟（少了 key，後面的解不開）。

## 只拆和解

```rust
let mut demuxer = media::open(source, Tracks::Sound)?;     // 看內容認出是什麼檔案，讀到第一個聲音
let track = demuxer.audio()?;                              // 格式，和有幾個 frame（檔案說的，或照長度猜的）
let mut decoder = media::audio_decoder(&track.config)?;
while let Some(packet) = demuxer.next_packet()? {
    let Packet::Audio(packet) = packet else { continue };
    decoder.send(&packet)?;
    while let Some(buffer) = decoder.receive()? {          // f32，每個聲道輪流；從第幾個 frame 開始
    }
}

// 影像的（`Tracks::SoundAndPictures`）：
let mut decoder = media::video_decoder(config)?;           // `demuxer.video()` 說的那一種，在這個 process 裡解
let sent = decoder.send(&packet)?;                         // `Sent::Full` 是沒收下：先把畫面收走，再交一次
match decoder.receive()? {
    Received::Picture(frame) => {}                         // 時間、大小、色彩；`frame.planes()` 是像素
    Received::NeedsPacket => {}                            // 沒有下一包就沒有畫面
    Received::Working => {}                                // 正在別的地方做，好了會叫醒問的人
}
decoder.finish();                                          // 沒有下一包了：到 `NeedsPacket` 為止是剩下的
```

- **要哪幾條軌**（`Tracks`）：`Sound` 只拿聲音，不管檔案裡還有什麼；`SoundAndPictures` 兩條都拿，影像解不了的檔案就是 `NotSupported`，不管它的聲音解不解得了（頁面可能有另一個來源）。兩條軌的 packet 混在一起出來，每一條各自照解碼的順序。
- **拖曳**：`demuxer.seek(frame)` 之後叫 `decoder.reset()`，接著的 packet 從那個位置之前一點開始，前面多的由用的人丟掉（MP3 的解碼器要先吃一段才會對；影像從前面最近的 key frame 開始）。回 `Sought::About` 的是估的：接下來的時間從估的位置算起。
- **都會等**：資料還沒來時 `DataSource::read` 停在那裡，所以每個檔案在自己的 thread 上跑。要它放手時叫 `DataSource::abort`。
- **聲音的時間都是 frame**：從聲音的開頭數，照檔案的取樣率。編碼器在前後多補的那些不算，解碼器會拿掉。
- **影像的時間是從檔案開頭起的微秒**（`VideoPacket::time`），解碼的順序和顯示的不一樣。沒有時間的不顯示，但是別張要用到它，照樣交給解碼器。`seek` 用的還是聲音的 frame；沒有聲音的檔案一個 frame 是一微秒（`Demuxer::rate`）。
- **影像的解碼器可能在別的地方做事**（顯示卡，在別的 process），所以和聲音的不同：問它的 thread 不會在裡面等，沒有答案時它說 `Working` 或 `Full`，有了就叫醒。那一種由外面給（`VideoDecoderFactory`，和 `AudioSinkFactory` 一樣），建的時候拿到叫醒的方法（`Wake`）：在哪條 thread、拿著什麼鎖都可以叫，多叫幾次也沒關係。
- **那個 process 可能沒了，新的還沒來**：解碼器中途說 `Gone`（不是它解不了；解不了是 `Lost`），建的時候說 `NoDecoder::Yet`，來了再叫醒。這個 process 自己解得了的話不等，自己接手；解不了才等，聲音照放。還沒解出一張就又沒了、連著第 3 次就不再等。`can_decode` 是不用試就知道解得了的：都說不行的檔案在 `Metadata` 之前就是播不了，網頁才會換下一個 `<source>`。
- **影像的解碼器有三種錯誤**（`VideoDecoderError`）：`File` 是檔案的錯，換誰解都一樣；`Lost` 是這個解碼器不行了，隨時可能，換一個接著解就好；`Gone` 是它所在的 process 沒了（上一條）。不能從最後交給它的 key frame 接，它可能還欠那之前的畫面。
- **一張畫面（`VideoFrame`）可以留著、交給別的 thread**，解碼器先關掉也沒關係，丟掉就是還給解碼器。`most_held` 是它最多讓人拿著幾張，拿滿了就不再給（FFmpeg 的沒有上限）。只在 GPU 上的（`VideoPixels::OnGpu`）`planes()` 是 `None`；`image()` 是給 canvas 的圖片，兩種都有，像素在畫到時才拿：GPU 上的由 `PictureOnGpu::copy` 抄回來，等得到為止，一張最多一次；抄完那張圖片就不再拿著 GPU 上的畫面。網頁留著很多張都沒畫時（圖案，或畫在還沒有人看到的 canvas 上），影像的 thread 先抄最舊的，只留 `most_held` 減掉播放要用的 5 張那麼多：不然解碼器沒有畫面可用，影片會停住。要在 GPU 上用那張圖片的不用等像素：`left_picture` 從圖片找回解碼器留下的那張（GPU 上的，或記憶體裡的三個平面）、要怎麼轉、是什麼色彩；不是影片的圖片沒有。像素只拿來複製或上傳，不拿來算位置：壞掉的串流，同一個位元組讀兩次可能不一樣。
- **`Error`**：`Read` 是資料來不了（不要了，或斷線），`NotSupported` 是播不了的檔案，`Malformed` 是壞掉的。出錯之後那個 demuxer 或 decoder 就不能再用。

## player 怎麼運作

- **幾條 thread 碰到同一個 player**：頁面的（播、暫停、問位置）、它的 `Media`（讀檔案、解聲音）、聲音的（拿走解好的、說什麼時候聽得到），有影像時還有它的 `VideoDecoder`。共用的狀態在一把鎖後面，讀檔案、解碼、叫 `ready` 和 `VideoSink::show` 時都不拿著它。
- **`Media` thread 有事做才有**（`MediaThreads`）：先解好一些（在播的 2 秒，暫停中的 0.5 秒，`Preload::Metadata` 只要第一段，有了就說 `Ready::Enough`），夠了就收掉，剩一半時再開。一個 renderer 最多 `MAX_MEDIA_THREADS` 條，超過的排隊，在播的先。過一陣子才有事做的（停著的影像）不各佔一條：由一條替全部的等（`Pool::start_later`）。
- **有 200 ms 才開始出聲**，中途斷掉之後也一樣，不然馬上又會斷。檔案已經到底時不用等。
- **位置照輸出說的算**（`AudioClock`）：「第幾個 frame 在什麼時候出來」，前後的照取樣率推。它說的時候那個 frame 多半還沒出來，所以要能往前推。不超過給出去的，也不往回走。暫停時停在當下，聲音實際停的地方晚一點點，接著播時從那裡開始，不會重複也不會漏。
- **改速度**（`Player::set_playback_rate`，`audio_renderer_algorithm`）：解好的是原來的速度，輸出要的時候才改，所以改了之後只有已經給出去的還是舊的速度。
  - 音調不變時是 WSOLA（照 Chromium 的 `AudioRendererAlgorithm`）：一塊 20 ms，前一半疊在上一塊的後一半上；下一塊從「照速度該到的地方」前後 15 ms 裡挑接起來最像的。先每 5 個位置比一次，再比最好的那個附近。只在檔案裡面挑，不拿開頭之前和結尾之後的靜音。
  - 不管音調時（`preservesPitch` 是 false）重新取樣，用 `media_base` 的 `SincKernel`。比重每 1/16 倍速一份，在 player 的鎖外面算。
  - 音調不變時，和 1 倍差不到一塊一個 frame 的，照原樣播。
  - 換速度時從聲音現在的地方接過去，沒有「啪」的一聲；最多多播一塊舊的（10 ms）。
  - **輸出的 frame 不再等於檔案的 frame**：`AudioTimeline` 記著從第幾個 frame 起是檔案的哪裡、多快，`AudioClock` 只管輸出的 frame 什麼時候出來，兩個合起來才是位置。清掉輸出（`flush`）或重開時從 0 重新數。
  - 要先解好多少照聽到的時間算：2 倍時要兩倍的檔案，最多算到 4 倍。
- **暫停之後把輸出關掉**，要播時再開，所以開著的不會比在播的多。從中間開始的會淡入。
- **沒有人聽得到時時間照走**（輸出滿了、開不了、通道斷了）：`Media` thread 留著，照系統的時鐘丟掉該播過的，照樣會播完。輸出有位置時，從那時的位置接著出聲。它一直佔著一條 thread；那條在等檔案時，由問位置的人發現聲音用完了，所以播的時候要定時問（元素的 `timeupdate` 本來就會）。
- **少掉的聲音補靜音，重複的只播一次**（`TrackReader`）。一次最多補 4,096 個 frame，壞檔案說中間空了很久時不會一次配一大塊。
- **猜的長度不準時**，讀到底之後用 `PlayerEvent::Duration` 再說一次。估的位置（`Sought::About`）讀到的底不算數，位置最多走到原本說的長度。
- **跳的時候**（`Player::seek`）位置馬上就是新的，解好的和輸出手上的都丟掉；讀檔案的那條 thread 可能正在等不要了的資料，用 `DataSource::interrupt` 叫它放手，由它自己去新的地方讀。跳了之後說的第一個 `PlayerEvent::Ready` 就是新的地方有聲音了（或到了結尾），之後和剛開始一樣，有 200 ms 才出聲。暫停時聲音還在淡出，也直接關掉輸出：混音的那一邊會淡完。
- **能跳到哪裡**（`Player::reach`）：知道多長的檔案哪裡都可以，沒有的再要就好。不知道多長的（電台）丟掉的要不回來，所以記著每 64 KiB 是第幾個 frame（`Demuxer::place`），從留著的部分往後一點起才算：跳過去之前可能又丟掉一些，解碼器也要先吃一段。只有自己拆的格式做得到（MP3 和 `.aac` 從中間讀得懂，MP4 的目錄留在記憶體，WebM 每隔幾秒寫一次時間），其他的開頭丟掉之後就不能跳。
- **循環時**（`Player::set_loop`）讀到底就回到第 0 個 frame 接著讀，解好的排在同一條隊伍後面，輸出不知道有接縫。player 裡的時間（給到哪裡、聽到哪裡）一直往前數，不回頭；`turns` 是還沒聽到的接縫，減掉這一輪的開頭才是檔案裡的位置。
  - 解好 2 秒，所以開頭要重新下載的長檔案，會提早差不多 2 秒去要。還沒來就停在結尾等，不算已經從頭開始。
  - 聲音過了接縫時說 `PlayerEvent::StartsAgain`，帶著那個時間。那是預告：之後可能暫停、斷掉、或時間變了再說一次，所以到了那時用 `Player::rounds` 問過了幾輪，和上次一樣就不算。
  - 半路關掉時，接上去的開頭丟掉；已經給了輸出的話，從聽到的地方重新給。
  - 不到 10 ms 的、開頭要不回來的（電台）、最後一段已經給了輸出才打開的，不接，照樣說 `Ended`，由用的人自己跳回去。

### 有影像時

- **影像的 thread（`player/video_renderer.rs`）一圈一圈走**：看現在的時間，決定下一件事（`next_step`，只看不做），放開鎖去做。沒事做時睡到下一張的時間，或被叫醒（`Signal`）；停著而且夠了就收掉。改了任何它看的東西，都要叫 `see_to_pictures`。
- **哪幾張、現在是哪一張在 `VideoRendererAlgorithm`**，不碰 thread 和時鐘，所以能單獨測。解好的最多排 4 張；解碼器只給人拿著幾張時（`most_held`）排得比那少一張，因為看的人可能還拿著上一張。
- **時間只有一個，是聲音的**。一張畫面的時間從「它在檔案的第幾個 frame」和 `AudioTimeline`、`AudioClock` 算出來，改速度、循環都在裡面。沒有聲音的地方補靜音；整個檔案都沒有聲音時，一個 frame 是一微秒，不開輸出。
- **一張畫面從它的時間起就是現在這一張**，到下一張的時間為止。第一張晚一點才開始的，之前也顯示它。
- **每一張有自己的號碼**（`VideoFrame::number`，從 1 起、跟著解出來的順序）：同一個時刻的兩張只有後面的會出現，算一張。循環時畫面的時間一直往上加，在檔案的什麼時間要問 `Player::picture`（`SeenPicture::time`）：下一輪的第一張還沒來時，現在這一張算在它自己那一輪。
- **`Ready::Current` 以上要等現在這一張解好**，開始走之前還要接下來 200 ms 內的。走了之後聲音不等影像：來不及的照樣顯示，除非更新的一張也到時間了；該顯示的還沒解好時，沒有別張用到的先不解（`is_skipping`），排回 2 張為止；後面的 key frame 時間到了還沒追上，就清空解碼器從它接。
- **有幾張沒有人看到**（`Player::quality`）：sink 說哪一張上了螢幕（`VideoEvent::Shown`，照號碼），兩次之間跳過的就是；解碼器太慢而不解的也算。跳了、停止循環、不在螢幕上的時候，前後兩張不相連，中間的不算漏。
- **能走到哪裡**看兩條軌裡讀得比較少的那一條（`State::there`）：影像還沒讀到的地方，聲音先不交給輸出。只有讀完的那一條不算。
- **兩條軌的封包由 `TrackReader` 一起讀**：兩條都有 2 秒了才停。影像的放進佇列；聲音已經夠了、影像還不夠時，讀到的聲音先留著不解。一共最多 150 MiB，超過就當檔案到這裡為止（Chromium 也是）。
- **跳了之後，那裡的那一張解好之前，原本的畫面留著**。解碼器要由它的 thread 清空，在那之前它給的都不要；中間沒有別張用到的不解。
- **循環時影像也接得起來**：兩輪的封包交給同一個解碼器，時間加上那一輪的開頭。半路關掉時，已經交給解碼器的下一輪記成不要，它給了就丟。
- **沒有人等下一張 10 秒後就放掉解碼器**（`LEFT`，`State::see_who_watches`）：暫停、播完，或在播但是不在螢幕上（捲出去、分頁在背景）。看得到的那一張留著，聲音和時間照走。要找的那一張還沒解好時不算，所以沒有人看時拖曳照樣會有新的一張。
- **之後換一個解碼器從最後一個時間已經到了的 key frame 接**，所以那之後的封包都留著，不用重新讀檔案。趕到現在的位置之前，原本那一張不換；中間沒有別張用到的不解。
- **要趕的超過 300 張時不放**（`is_far_from_key`；1080p 約 0.5 到 0.7 秒），那之後的封包超過 75 MiB 時也一樣：照有人看時那樣解，等下一個 key frame 的時間到了再放。
- **解碼器不行了（`Lost`）就換下一個，所在的 process 沒了（`Gone`）就等新的，或換這個 process 裡的**，也從那個 key frame 接。只在 GPU 上的畫面和 GPU process 一起不見時，清空同一個解碼器再解一次。
- **關掉 player 不等解碼器**：影像的 thread 自己收，解碼器卡住時也只有它卡住。

## 拆和解怎麼運作

- **`Demuxer` 和 `AudioDecoder` 是自己的介面**：解碼的是 Symphonia（`symphonia_decoder`），Opus 是 FFmpeg（`ffmpeg_audio_decoder`），AAC 是系統的：macOS 和 Windows 的在 `platform_audio_decoder`，Linux 的是系統裝的 FFmpeg，用起來和自己的一樣，所以也在 `ffmpeg_audio_decoder`；拆檔案的 WAV、FLAC、Ogg 是 Symphonia（`symphonia_demuxer`），MP3 和 `.aac`（`mpeg_audio_demuxer`、`mp3_frame`、`adts`）、MP4（`mp4_demuxer`）和 WebM（`webm_demuxer`）是自己的。同一種檔案可以換解碼器，也可以換拆檔案的。
- **認檔案看開頭 8 個位元組**：認不得的當成 MP3 或 `.aac`，在前 64 KiB 找得到連續兩個同一種的 frame 才算（和 FFmpeg 一樣），找不到就是播不了的檔案。
- **VP9 由 FFmpeg 解**（`ffmpeg_video_decoder`），H.264 由系統解（`platform_video_decoder`，每個平台一個模組：Windows 是 Media Foundation，Linux 是系統裝的 `libavcodec`），macOS 的不在這個 process 裡解。FFmpeg 開幾條 thread 照畫面的大小（Chromium 對 H.264 的算法，VP9 和 Linux 的 H.264 也用它），每條各拿到一包之後才會有第一張；Windows 的小於 720p 用 1 條，其他 3 條，再多不會更快。
- **系統的解碼器只說畫面多大，不說看哪裡、什麼色彩，解不了的也不說**（Windows，和 Linux 上用 OpenH264 的）：這些由自己讀串流（`media_base` 的 `H264Stream`，和 `viz` 給 macOS 的硬體用的是同一份），每一包給一個流水號，畫面回來時照號碼找回它的時間和 SPS。解不了的先擋：10 bit、4:2:2、4:4:4，Windows 上編碼的寬不到 48、高不到 32 的，Linux 上只有 OpenH264 時交錯的。壞到一張都解不出來的封包 Windows 的也不說，所以是跳過去接著播，不像 FFmpeg 是錯誤；完全沒有畫面的封包自己看，和 FFmpeg 一樣是錯誤。
- **Linux 的 H.264 換大小、拖曳時換一個解碼器**：OpenH264 換大小時會丟掉留著的幾張，有的版本的 `flush` 忘不掉之前的。所以換大小時先讓舊的把留著的都給完（`next` 是等著新解碼器的那一包），再建新的；拖曳時直接丟掉。
- **畫面留在解碼器放的地方**（`PictureInMemory`）：Windows 的帶著裁掉的邊，`VideoPlane` 只給看得到的那幾列，不另外複製。
- **畫面怎麼顯示只在 `VideoFrame::new` 決定**：解碼器說的是串流寫了什麼，顯示時多大、什麼色彩由它算，誰解的看起來才會一樣。像素的形狀先聽檔案的，色彩先聽串流的（Chromium 的順序）；色彩都沒說時，開檔案的照高度猜，不到 720 是 BT.601，其他的是 BT.709；網頁一段一段給的一律是 BT.709（`VideoConfig::is_pushed`），中途換大小時顏色才不會跳。
- **一張畫面也是一張圖片**（`VideoFrame::image`，`video_image`）：轉正的 RGBA，raster 第一次畫到時才轉，留到沒有人拿著那張為止，所以同一張不管畫幾次、問幾次都只轉一次。像素不是正方形的不在這裡拉開，由畫的人照 `shown_size` 縮放。一次做 16 個像素，用 `i16` 的整數，1080p 一張約 3 ms。
- **FFmpeg 的聲音解碼器跳了之後重開一個**（約 0.1 ms）：它自己的 `flush` 會留著 HE-AAC 的一點聲音，回到檔案開頭時聽得到（最大到 0.5，43 ms）。跳到別的地方有多解的那 1 秒蓋過去。
- **MP3 自己拆是為了拖曳**：檔案裡沒有寫時間，Symphonia 只會照比例跳，或從頭讀過去。
  - 從頭讀過的部分（播過的，和拖曳時順著已經下載好的走過的）每一秒記一個位置，在裡面拖曳是準的。記滿 65,536 個時隔一個丟一個，之後每兩秒記一個。
  - 沒讀過的用估的：開頭的 Xing 或 VBRI 有對照表就用它，沒有就照比例，從讀過的地方算到檔案的最後。估完之後從那裡讀過的也記著，往回拖時同一個時間是同一個聲音。
  - 不知道檔案多長、也沒有對照表時沒得估，從讀過的地方一路讀過去。來源不能跳時也是：反正前面的都要先來，順便數就是準的。
  - 開頭寫的大小和檔案差超過十六分之一時，它說的長度和對照表都不算：是接起來的好幾個檔案，或被剪掉了一段。
- **FLAC 和 Ogg 的拖曳**：WAV 的位置算得出來，這兩種要找。都找得準（`Sought::Exactly`）。
  - 來源能跳、也知道多長時，由 Symphonia 在檔案裡折半找（FLAC 有對照表就先用它縮小範圍）。最後一秒從前一秒開始找：它要看得到後面的一包才找得到。
  - 不能的話順著讀，要的地方之前的只拆不解；要往回時從頭再讀。
  - 找不到時（檔案壞了、比它說的短、對照表是錯的）也改成順著讀，之後都是。對照表可以錯到讓它一直找下去，所以跳了 128 次就不找了。
  - Symphonia 有一個錯要繞過：FLAC 往回跳時可能把後面的當成假的丟掉，所以往回就重新打開檔案。升級它時看上游修了沒有。
- **MP4 自己拆，分成五個檔案**：`mp4_box` 是一格一格的結構和欄位，`mp4_track` 是一條軌怎麼編的、播哪幾段，`mp4_samples` 是每一包在哪裡，`mp4_walk` 是一條軌走到哪裡（分段的檔案邊走邊讀每一段的目錄），`mp4_demuxer` 把聲音和影像的兩條排成一條。`mp4_track` 和 `mp4_samples` 只吃位元組，不管資料是怎麼來的。只取聲音和影像要的部分，各用第一條播得了的。
  - **兩條軌照檔案裡的順序拿**，一般的檔案從頭讀到尾一次。兩條的時間差超過 1 秒時先讀時間早的，這時才會跳（FFmpeg 的 `mov_find_next_sample`）；來源不能跳時一律照檔案的順序。
  - **影像**（H.264 和 VP9）：哪幾張是 key frame 看 `stss`，分段的看 `trun` 的旗標。edit list 沒有播到的那幾張照樣交出去，只是沒有時間；一段從一張的中間開始時，那一張從那一段的開頭就在。最後一張寫長度是 0 的也要顯示。像素的形狀先看 `pasp`，再看 `tkhd` 的大小；旋轉只認直角的。畫面的格式（4:2:0、8 位元）不用等解碼器說，`avcC`（`h264`）和 `vpcC` 裡就有。
  - **目錄留著檔案裡原本的位元組**，要用時才查：檔案謊報有多少個時不會多要記憶體。整個目錄最多 64 MiB。
  - **播哪幾段照 edit list（`elst`）**：編碼器在開頭多補的就是這樣丟掉的。有好幾段就一段接一段播，和 Chrome 一樣；開頭的空白是靜音。那些時間是照整個檔案的時鐘（常常是毫秒）寫的，所以離結尾不到一格的就是到結尾。沒有 edit list 時看 iTunes 寫的（`iTunSMPB`），再看 Opus 自己說的。
  - **AAC 和 MP3 的取樣率、聲道、一包幾個 frame 是解一包看出來的**（`AacForm`、`FrameHeader`）：檔案寫的可能只是 HE-AAC 的下半部，它的上半部有沒有、是不是兩個聲道，有時只有聲音自己知道。
  - **系統的 AAC 解碼器要先說好是哪一種**（macOS、Windows）：檔案的設定先讀懂（`SpecificConfig`），重新組一份給它，它就照那個解；所以是哪一種要在打開檔案時看第一個封包決定（`media_platform` 的 `of_packet`）。
  - **聲音的解碼器可以晚一點才給**（`AudioDecoder::held`、`finish`；Windows 的 AAC 晚一包）：它留著的不能當成靜音，也不能一直等。`TrackReader` 知道後面沒有接著的聲音時（檔案完了、換設定、離下一包超過 1/20 秒）才叫 `finish`，因為之後它會重新開始，聽得出來；只是還不知道（網頁還沒給、只有聲音的檔案還沒讀到下一包）就不叫。
  - **拖曳時多解前面 1 秒**，每種編碼都是：HE-AAC 的上半部怎麼還原，隔一陣子才說一次。
  - **分段的（fragmented）**：每一段有自己的目錄。走過的、和檔案的 `sidx` 說的位置都記著，跳的時候從最近的一個走過去。`sidx` 說的是影像從哪裡開始，聲音可能在前一段，所以跳過頭時退一段。
  - **分段的檔案多長**：有說（`mehd`、`sidx`）就用它；再來是檔案最後的目錄（`mfra`），從它說的最後一段讀出結尾，它說的位置也記著，跳的時候用。都沒有就照開頭 2 秒的大小推，讀到底才準（影像的第一張比別張大很多，只看第一段會差到十倍）。來源不能跳時不看最後，也只用第一段推，不然要讀兩次。
  - **`mfra` 說的是顯示的時間**，比解碼的晚。段裡有寫自己從什麼時候開始（`tfdt`）的才用它，不然跳過去之後全部的時間都會偏。
- **WebM 自己拆，分成六個檔案**：`ebml` 是一格一格的結構，`webm_track` 是一條軌怎麼編的，`vorbis` 是每一包 Vorbis 多長，`vp9` 是哪一種 VP9 播得了、一包裡有沒有要顯示的（開頭由 `media_base` 的 `vp9` 讀），`webm_demuxer` 照這些去讀檔案，`webm_stream_parser` 拆網頁推進來的。聲音和影像各用第一條播得了的。
  - **一格接一格走過去，不管它在哪一層**：cluster 進去看，不要的照長度跳過。邊錄邊寫的檔案（Chrome 的 `MediaRecorder`）不說整個檔案和每個 cluster 多長，這樣走就不用分開處理。
  - **索引（`Cues`）要用時才讀**：它多半在檔案的最後，第一次跳到還不知道的地方才去拿。沒有的話、或要去的地方離走過的不到 1 秒時，從走過的最近一個 cluster 走過去。有影像時，只有聲音的索引不算：它不知道 key frame 在哪裡。
  - **哪幾張是 key frame 看 VP9 自己的開頭**，不看檔案的旗標：有的檔案每一張都說是，或都說不是（FFmpeg 也是看開頭）。是不是 8 位元的 4:2:0 也只有那裡說得準，所以打開時先看第一張。
  - **不顯示的那幾張**（VP9 的 alt-ref，只給別張用）照樣交給解碼器，只是沒有時間。
  - **跳到影像**：從那之前最近的 key frame 開始，聲音從前 0.2 秒開始（只有聲音時是 1 秒，但是影像的一秒大得多）；key frame 之前的畫面和用不到的聲音都不交出去。
  - **一條軌先沒有了**：兩條照時間排，所以讀到的時間過了 1 秒還沒有，就當成那一秒裡沒有。不這樣的話，要讀完整個檔案才知道聲音已經結束。
  - **第 0 個 frame**：整個檔案的第一個 block（影像的也算）的時間，加上開頭不播的（`CodecDelay`，沒寫時 Opus 看它自己的標頭，Vorbis 是第一包：它只給下一包用）。從長的檔案剪下來的，時間可能從中間開始。
  - **Vorbis 的一包多長寫在它的開頭**，但是要知道前一包是長的還是短的，所以跳了之後的第一包可能不知道。哪一種是長的寫在設定的最後面，前面的長度要整份解開才知道，所以從後面往回讀，和 FFmpeg 一樣。
  - **一個 block 可以有好幾包**（lacing，省幾個位元組），時間只有第一包的，後面的接著算。
  - **沒說多長的**，整個檔案都在手上時打開就走一遍（只看每一包多長，不解碼），還沒全部來就等來了再看。
- **檔案說的時間不一定準**（`packet_times`）：時鐘比取樣率粗的有誤差，錄音做出來的寫的是那一包什麼時候到（Chrome 錄的量過差 −6 到 12 ms）。所以和上一包的結尾差不到 50 ms 的，當成接著它，不然會補出一小段一小段的靜音；差更多的才是真的空了一段。跳了之後從檔案說的時間重新開始。
- **Opus 解出來的不一定是一包對一包**：FFmpeg 解最窄的那一種時留著 24 個 frame，下一包才交出來。`FfmpegAudioDecoder` 記著還欠多少（一包該有多長寫在它的開頭，`opus`），時間照那個算；不記的話，那 24 個會變成一段靜音。
- **跳到 Opus 的中間時，多解前面約 0.34 秒**：規範說至少 80 ms，但是純音那時還差兩成；0.34 秒之後和沒有跳過一樣。那是 Ogg 的；MP4 和 WebM 的不管是哪一種聲音，一律多解 1 秒（有影像的 WebM 最少 0.2 秒）。
- **Ogg 的長度寫在最後一頁**：來源能跳時打開檔案就先去讀（多一個請求），不能就等全部下載完（開頭已經丟掉的，讀到最後）才知道。
- **接在一起的 Ogg 只有第一個**：後面的可能是別的取樣率和聲道，當成結束。
- **`Bytes` 讓拆檔案的直接看檔案裡的位元組**：往前看一點再回來（64 KiB 以內）不會跟來源要第二次。來源不能跳時，往前多遠都是照順序讀過去。
- **壞掉的一包沒有聲音，後面的照播**，位置不變：`AudioBuffer::start` 會跳過那一段，由用的人補靜音。檔案被截斷時，播到斷掉的地方就結束。
- **Symphonia 遇到壞檔案可能 panic**，所以呼叫它的地方都接住（`or_malformed`），當成檔案壞掉。
- **來源壞了要自己記**（`Link`）：打開檔案時，Symphonia 會把讀取的錯誤說成「認不得的格式」，原因要看我們記的。來源失敗一次之後就要一直失敗（被 `interrupt` 打斷的到取消為止）：Symphonia 會略過有些讀取的錯誤，再讀一次時才會發現。
- **Symphonia 讀標題的功能不要打開**（`symphonia` 的 `id3v1`、`ape` 這些 feature）：打開的話，它開每個檔案都先去最後面找，網路上的檔案要多一個請求。FLAC 和 Ogg 的標題和封面是格式的一部分，它一定會讀，留在記憶體裡。
- **ID3v2 自己跳過**（`id3`）：裡面是標題和封面圖片，用不到；給 Symphonia 讀的話，圖片會整張留在記憶體，標籤太長時（超過 1 MB）也找不到後面的聲音。
- **長度**：檔案有說就用它的。沒說時，PCM 用位元組數算；MP3 先看 16 個 frame，用平均的大小推（位元率一直變的檔案會不準）；`.aac` 看 128 個，它的 frame 很少一樣大。伺服器沒說檔案多長時就不知道，全部來了再看一次（`Player::loaded`；正在讀的自己會發現）：當成那時才打開，所以和一開始就知道多大的說的一樣。開頭已經丟掉的不能再打開，讀到最後才知道。

## `canPlayType` 的表

在 `mime`，和 Chromium 的 `media::MimeUtil` 一樣。H.264 的 `codecs` 寫著 profile、限制和 level（`avc1.640028`），由 `h264::can_play` 看：Chrome 解得了的裡面，10 bit、4:2:2、4:4:4 的這裡解不了，回答空字串。VP9 的寫著 profile、level 和位元數（`vp09.00.10.08`），由 `vp9::can_play` 看，只有 profile 0 播得了；`vp9` 這種舊的寫法只有 `video/webm` 認得。VP8 和 AV1 是空字串。加一種格式時，`Cargo.toml` 的 `symphonia` 的 feature、`AudioCodec`、這張表和測試一起改。

**H.264 和 AAC 要有解碼器才播得了**（`Decoders`，Chromium 的 `media::MediaClient` 回答的那一部分）：這兩種不是每台電腦、每種跑法都有。`Decoders::of_this_process()` 是這個 process 自己有的：AAC 和 Windows、Linux 的 H.264 是系統的有沒有載入成功（Linux 的另外真的開一次：Fedora 沒有裝 OpenH264 時放著一個空殼）；macOS 的 H.264 一律沒有。GPU process 裡有沒有 H.264 的，由 `renderer` 加上去（`render_thread::media_player::decoders`）。`codecs` 裡有一個沒有解碼器就是空字串；沒寫 `codecs` 的類型，裡面可能有的都解不了才是空字串（沒有 AAC 時的 `audio/aac`）。給 `<video>` 多一種 H.264 或 AAC 的解碼器時，這裡和 `media_player::decoders` 要一起改，不然網頁以為播不了。

`mime::can_be_pushed` 是一段一段給時的（`MediaSource.isTypeSupported()`）：一定要說 `codecs`，每一個都要播得了；只有 MP4 和 WebM。MP4 裡的 MP3 收，Chromium 不收：瀏覽器不收 `audio/mpeg` 時，hls.js 就是這樣包的。

## 測試

`cargo test -p media`。測試用的 MP3、FLAC、Ogg 和 `ffmpeg` 解出來的樣子在 `tests/data/`（怎麼做的見那裡的 README）；WAV（`wav.rs`）和 FLAC（`flac.rs`）由測試自己組，Ogg 的頁由測試拆開再組（`ogg.rs`）。`broken.rs` 把檔案剪短、改掉幾個位元組，確認不會 panic 也不會卡住，拖曳也是；也在每一次讀的時候打斷它，看之後跳到別的地方對不對。`mp3_frames.rs` 自己做出每一種版本、位元率、聲道的 frame，逐個 packet 和 Symphonia 從頭拆的比；`mp3_seek.rs` 看拖曳之後的聲音和從頭解的是不是一樣，估的差多少。`opus.rs` 是 Opus：開頭不播的有多少種、解碼器留著的。`mp4.rs`、`mp4_forms.rs`、`mp4_fragments.rs` 自己組 MP4（裡面多半是每個 sample 是自己編號的 FLAC）：目錄在前或在後、edit list、同一件事的各種寫法、分段的；`mp4_pictures.rs` 是有影像的：兩條軌放得多開、一段幾張、哪幾張顯示多久、怎麼轉、多長、跳到哪裡，和 `ffmpeg` 做的 `pictures.mp4`；`webm_pictures.rs` 是 WebM 的，自己組；`broken_pictures.rs` 把兩種有影像的檔案剪短、改掉、讀到一半打斷；`aac.rs` 是 AAC 的三種，用 `media_ffmpeg` 的樣本和 `tests/data/` 的 `.m4a`；`adts.rs` 是 `.aac`。`webm.rs` 把 Ogg 裡的那幾包裝進自己組的 WebM，解出來的要和 Ogg 的一樣：索引在前、在後、沒有，說不說長度，一個 block 有幾包，時間跳動的。`video_decoder.rs` 是影像的解碼器：這個 process 自己有的（VP9，macOS 以外還有系統的 H.264），和一個行為像硬體的假解碼器（`hardware.rs`：自己的 thread、晚一點才回、在路上的包和給人拿著的畫面都有上限、隨時可能不行了）；畫面的內容、順序、時間、清空、壞掉的。H.264 該解出什麼，是 `media_ffmpeg` 的樣本裡存成無損的 VP9 的那些畫面，所以要和它比的測試在哪個平台上都不用另一個 H.264 解碼器。`h264_decoder.rs`（macOS 上沒有）只有 H.264 才有的：中途換大小、大小、像素的形狀和色彩；灰色的 H.264 由測試自己寫（`h264.rs`），隨它說。`player.rs` 用測試自己的喇叭和檔案（`speaker.rs`）：檔案的每個 sample 是它的編號，所以看拿到的聲音就知道是從哪裡來的；什麼時候聽得到由測試說，不用真的等。`player_video.rs` 是有影像的 player：測試的螢幕（`screen.rs`）照被告訴的時間換畫面，看每一刻看到的是不是那時聽到的那一張；檔案和喇叭由測試做，解碼器是這個 process 自己的或假的硬體；最後一個測試用固定的亂數做各種動作、弄丟解碼器和螢幕，看之後還對不對、有沒有東西沒放掉。`player_seek.rs` 是 player 的跳，`player_loop.rs` 是循環，`player_rate.rs` 是別的速度時什麼時候聽到哪裡（改出來的聲音好不好由 `audio_renderer_algorithm` 自己的測試量：純音的音調和雜音、換速度時有沒有跳、時間對不對）。`chunks.rs` 是播網頁一段一段給的：缺口、拿走一個、結束了又打開、跳到還沒有的地方；最後一個測試用固定的亂數做網頁會做的各種事，看聽到的每一個 frame 對不對、會不會卡住。`download.rs` 由測試當伺服器：給不給一段、什麼時候斷、從哪裡開始給都由它說；`a_file_that_is_read_anywhere` 用固定的亂數讀任何地方，看讀到的對不對、會不會等不到。
