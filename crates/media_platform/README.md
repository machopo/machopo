# media_platform

系統自己的解碼器，包成 safe 的 API：AAC（Chromium 的 `media::AudioToolboxAudioDecoder` 在 macOS 上、`media::MediaFoundationAudioDecoder` 在 Windows 上做的事），Windows 的還有 H.264，用 CPU 解的和用顯示卡解的。它只解碼：壓縮的封包進來，聲音或畫面出去；不認得檔案格式、網頁和播放流程，只依賴系統的介面的綁定（`sanity.py deps` 檢查）。

目前有 macOS 和 Windows 的，在其他平台上這個 crate 是空的。macOS 的 H.264 不在這裡：系統的解碼器在 GPU process 裡用（`viz` 的 `video_toolbox_video_decoder`）。

系統的解碼器講 C（Windows 的是 COM），所以這個 crate 可以寫 `unsafe`，論證在 `soundness.md`。

## 用法

```rust
media_platform::load();                    // 進 sandbox 之前：找到解碼器。不在 sandbox 裡的不用叫
let said = AacFormat {                     // 檔案的 `AudioSpecificConfig` 說的，由用的人讀懂
    kind: AacKind::LowComplexity,
    core_rate: 24_000,                     // AAC 本身的取樣率：HE-AAC 解出來是兩倍
    arrangement: 2,                        // 聲道的排法，AAC 的編號（1 到 7）
};
// 檔案不一定說得出自己是 HE-AAC，所以看第一個封包；知道是哪一種的用 `AacDecoder::new`。
let mut decoder = AacDecoder::of_packet(said, &packets[0])?;
let format = *decoder.format();
for packet in packets {
    let samples = decoder.decode(packet)?; // `format.frames()` 個 frame，各聲道輪流
}
decoder.reset();                           // 接下來的封包是別的地方的
```

這是 macOS 的。**Windows 的晚一包**：`decode` 給的是前一包的聲音，第一包之後是 `None`；最後一包的要用 `finish()` 拿（之後的封包重新開始，不接著它）。錯誤也是前一包的。

```rust
for packet in packets {
    if let Some(samples) = decoder.decode(packet)? { /* 前一包的 */ }
}
if let Some(samples) = decoder.finish()? { /* 最後一包的 */ }
```

沒有藏成和 macOS 一樣，是因為藏不掉：什麼時候後面沒有了，只有用的人知道，猜錯的話聽得出來。

H.264（Windows）：

```rust
// 編碼的大小（16 的倍數）、最多幾個 pixel、幾條 thread
let mut decoder = H264Decoder::new((640, 368), 4096 * 2304, 1)?;
decoder.send(&packet, 7)?;                 // 一張畫面，Annex B；第一個要帶著 SPS 和 PPS。數字會跟著畫面回來
while let Some(frame) = decoder.receive()? {
    let [y, u, v] = frame.planes();        // I420，一列接一列，中間沒有空隙
}
decoder.finish()?;                         // 沒有下一包了：接著 `receive` 給剩下的
decoder.reset();                           // 接下來的封包是別的地方的，要再帶一次 SPS 和 PPS
```

用顯示卡解的 H.264（Windows）：

```rust
let device = Arc::new(D3d11Device::open(&d3d12)?);     // 進 sandbox 之前，在畫畫面的 device 旁邊開一個
let mut decoder = D3d11H264Decoder::new(&device, &d3d12, (640, 368), 4096 * 2304)?;
decoder.send(&packet, 7)?;                 // 和上面一樣；會先等前面的都解完
while let Some(picture) = decoder.receive()? {
    let picture = picture.wait()?;         // 等顯示卡做完。不等也可以先放著，或丟掉
    picture.texture();                     // D3D12 的 NV12，畫面在左上角。`picture` 還在就不會被蓋掉
}
decoder.finish()?;
```

## AAC

兩邊都是這樣的：

- **每一段都一樣長**：LC 是 1,024 個 frame，HE-AAC（兩種）是 2,048。
- **聲道照 WAVE 的順序**。
- **每個 sample 都是有限的數**：壞的封包會讓系統給出無限大或 NaN，換成 0。沒有限制在 -1 到 1 之間；Windows 的限制在 -8 到 8，那裡壞的封包會有大到像爆音的值。
- **封包壞了是 `InvalidData`**，後面的可能照樣解得出來，像從那裡重新開始。Windows 的有時會自己補一段聲音，就沒有錯誤。
- **`NotSupported` 是系統沒有這種的解碼器**：Main、SSR、LTP 和 960 個 frame 的 `AacFormat` 說不出來，由用的人擋；取樣率要在 8,000 到 96,000 之間。沒有的還有：macOS 的 HE-AAC 沒有 3 個和 5 個聲道的，Windows 的沒有 8 個聲道的（排法 7），HE-AAC 本身的取樣率只到 48,000。
- **有的檔案裡一部分只說「這裡是雜音」（PNS）**，每個解碼器自己產生，和 FFmpeg 的不同，每次也不同。

只有 macOS 的：

- **HE-AAC 的開頭**（和 `reset` 之後）系統少給 962 個 frame，這裡在前面補靜音，所以第一段也一樣長；FFmpeg 那一段幾乎是 0。
- **解碼器不知道自己解的是不是它**：LC 的封包交給 HE-AAC 的解碼器照樣解得出來，取樣率是兩倍；反過來少了上半部的頻率。說是由一個聲道做成兩個的（`HighEfficiencyV2`），封包裡沒有的話兩個聲道都是那一個。
- **`of_packet` 怎麼看出來**：HE-AAC 的封包裡，做出上半部的資料放在 LC 的解碼器會跳過的地方。所以找封包裡每個長得像的地方，把它拿掉、把它的內容換掉，各用 LC 解一次，聲音都不變就是（一個檔案 1 到 3 ms）。封包一定要解得開。極少數 LC 的封包會剛好像（約兩萬個裡一個），聲音一樣，只是取樣率是兩倍。一個聲道的 HE-AAC 一律當成兩個，和 FFmpeg 一樣：第二個聲道有沒有要到解碼才知道。沒有解碼器的排法（3 個和 5 個聲道）只解下半部。
- **同樣的封包，每次解出來不一定每個 bit 相同**：最後一位的捨入和呼叫時堆疊的位置有關（差在 0.000001 以下）。

只有 Windows 的：

- **解碼器自己發現是哪一種**，所以 `of_packet` 是解一包看它說什麼。說好的是 LC、封包是 HE-AAC 的，那一包是 `NotSupported`，不會少一半頻率默默地播。取樣率 24,000 Hz 以下的 LC，它一打開時也先說自己是兩倍，解了第一包才改回來。
- **沒有辦法要它馬上給**：試過低延遲的設定、每包都叫它吐出來、後面補一個空的封包，不是沒有用，就是聲音壞掉。
- **壞掉的封包有兩種**：它自己補一段，或是什麼都不出來。後一種可能從此都沒有聲音（雙聲道的 HE-AAC 裡混進一個聲道的），所以只要送了一包、前一包的聲音沒出來，就叫它吐出前一包的，從這一包重新開始。重新開始之後，HE-AAC 的上半部要等檔案再說一次怎麼還原，在那之前比較悶。
- **檔案的取樣率不是標準的那 12 個時**，照標準（ISO/IEC 14496-3 的表 4.82）換成最近的那一個給它，它不收別的；聲音一樣，只是播的速度由用的人照檔案說的。

## H.264，用 CPU（Windows）

Media Foundation 的軟體解碼器。解出來的和 FFmpeg 逐 byte 相同（規格規定的），除了下面說的矮的。用的人（`media` 的 `platform_video_decoder`）要知道的：

- **給編碼的整張，不裁**：寬和高都是 16 的倍數。要看哪裡、像素的形狀、色彩都要自己讀 SPS（`media_base` 的 `Sps`）。SPS 說要裁的，它照樣給整張（要它給 NV12 時左邊或上面有裁的會放錯位置，這裡要的是 I420，不會）。
- **編碼的寬不到 48、高不到 32 的，它一張都不給，也不說**。編碼的高是 32 和 48 的，有些 pixel 和規格差一點（約 0.1 dB），看不出來。
- **先問 `receive` 到沒有，再 `send`**：它有畫面可給時不收。這樣做了還不收就是 `InvalidData`：封包壞掉之後，它有時會變成既不收也不給。
- **壞掉的封包多半不是錯誤**：它用旁邊的補一張，或是少一張。完全沒有畫面的封包它也不說什麼。
- **中途可以換大小**，不用建新的，只要那一包帶著新的 SPS 和 PPS。
- **畫面不用等**：設成低延遲，只留著還有別張要排在它前面的，最多兩張。
- **只用 CPU**：建的時候就關掉它的硬體加速，它自己會用的那一種不在 sandbox 的考慮裡。
- **畫面用的記憶體會重複用**：`VideoFrame` 丟掉之後，那一塊給同樣大小的下一張。1080p 比每張都要新的快一成，4K 快兩成。
- **10 bit、4:2:2、4:4:4 沒有**（`InvalidData`），沒有顏色的可以。

## H.264，用顯示卡（Windows）

同一個 Media Foundation 的解碼器，給它一個 D3D11 的 device 它就用顯示卡解，解析也是它做（Firefox 的做法）。上面說的多半一樣，不一樣的：

- **它解進自己的 texture，別的 device 用不了**，所以每一張由顯示卡複製一次，到 D3D11 和 D3D12 都打得開的 texture。
- **`D3d11Device::open` 要在進 sandbox 之前叫**：之後建不了 device，而且沒有先叫過 `MFStartup` 的話，解碼器會一直等不到畫面。整個 process 開一個，每個解碼器共用，中位數約 60 ms。`device()` 給別人也在上面畫（`viz` 的 WebGL）：immediate context 已經設成哪條 thread 都能用，但別人的一個呼叫還沒做完時，解碼器要等。
- **一個解碼器只解一種大小、一組參數**：換了就 `finish`、`receive` 到沒有、丟掉，再建一個。
- **前一張沒做完不給下一包，丟掉之前也先等完**：驅動一次收到太多，或還在解時 texture 就沒了，可能讓整台電腦的影片引擎停住，要重新開機。這兩件事由這個 crate 守，用的人不用管；**同時有幾個解碼器由用的人管**，試過的最多是 8 個。
- **顯示卡不解的是錯誤**，不會悄悄換成 CPU：建不起來，或第一次 `receive` 時說。
- **device 壞了是錯誤，之後都是**（`is_lost`），等的也不會卡住。device 還在、顯示卡卻一直不做完時會一直等，由用的人發現（`viz` 看每個呼叫花了多久）。

## 怎麼找到解碼器（macOS）

一般的程式用 `AudioConverter`。它要向別的 process 問系統和使用者裝了哪些解碼器，renderer 的 sandbox 不准；進去之前先問，問到的連線會一直留著，進去之後照樣有人回答，sandbox 就多了一個洞。所以這裡直接載入系統放解碼器的那個檔案（`AudioCodecs.component`），用 `AudioCodec.h` 公開的介面叫它，誰都不問：

- 載入要讀檔案，只能在進 sandbox 之前（`load`，約 1 ms）；之後建解碼器、解碼都不用別的東西。
- `AudioFileStream` 說得出封包是哪一種，但是它也要找別的 process，所以自己看（`src/sbr.rs`）。
- `AudioConverter` 會檢查、會幫忙轉換的都沒有了，由這個 crate 做：設定由讀懂的欄位重新組（不把檔案裡的 bytes 交給系統），永遠給解碼器最多會用到的空間。
- 產生解碼器的三個函式的名字寫在 `library.rs`，和那個檔案旁邊的 `Info.plist` 寫的一樣。換了名字就是沒有 AAC（`has_aac` 是 `false`），測試會失敗。

## 怎麼找到解碼器（Windows）

一般的程式用 COM 找：它要讀登錄檔，還要先叫 `MFStartup`，那會讓 process 一直留著使用者登錄機碼的 handle。renderer 進了 sandbox 之後兩樣都做不到，也不該留著（只有用顯示卡解的要 `MFStartup`，那在 GPU process 裡）。所以這裡直接載入放解碼器的檔案（AAC 是 `MSAudDecMFT.dll`，H.264 是 `msmpeg2vdec.dll`），向它的 `DllGetClassObject` 要（介面都是公開的，解出來的和一般的找法一樣）：

- 載入要讀檔案，只能在進 sandbox 之前（`load`，約 4 ms）；之後建解碼器、解碼都不用別的東西。
- 函式都在執行時才查，不連結 `mfplat.dll`：有的 Windows 沒有它（N 版），而且它會帶進 `user32.dll`，renderer 的 sandbox 不給，連結了每一個 renderer 都會起不來。
- 兩個檔案各自可能沒有：`has_aac`、`has_h264`。
- AAC 的檔案的設定不原樣交給它，和 macOS 一樣由讀懂的欄位重新組，聲道的排法只給 1 到 6。H.264 的 SPS 和 PPS 在封包裡，由它自己讀。

## 測試

`cargo test -p media_platform`，在 macOS 和 Windows 上有。整合測試在 `tests/it/`：

- `decode.rs`：三種和 FFmpeg 解出來的比，用 `media_ffmpeg` 的樣本；重設、從封包看出是哪一種、有哪些解碼器、好幾條 thread。
- `channels.rs`：每個聲道有自己的音，確認在對的位置；取樣率低的 LC 不會被當成 HE-AAC。樣本在 `tests/samples/`，`make.py` 做的。
- `bad_data.rs`：改壞的封包、說錯的設定，只會有錯誤或一樣長的聲音；壞封包之後和從那裡重新開始一樣（macOS）。
- `late.rs`（Windows）：聲音是哪一包的、結尾、重設；壞封包之後和沒有壞過、或從那裡重新開始一樣；封包不是說好的那一種。
- `h264.rs`（Windows）：和 FFmpeg 解出來的比（用 `media_ffmpeg` 的樣本和它的 `expected.txt`），數字跟著對的畫面回來，中途換大小、重設、畫面留著、記憶體重複用，太小、太大、別種的，改壞的封包。
- `src/sbr.rs` 的單元測試（macOS）：從封包找出上半部，用假的解碼器。
- `src/macos/decoder.rs`、`src/windows/aac_decoder.rs`、`src/windows/h264_decoder.rs` 的單元測試：解碼器只寫它該寫的那麼多，`soundness.md` 靠這件事。
- `src/windows/d3d11/tests.rs`：複製到兩個 device 共用的 texture、等顯示卡、texture 重複用，和不收的，用 CPU 的 device（WARP），不碰顯示卡。真的用顯示卡解的在 `viz` 的 `by_the_gpu.rs`，手動跑（`docs/testing.md`）。

在 renderer 的 sandbox 裡解：`cargo test -p shell --test it decoded_`。
