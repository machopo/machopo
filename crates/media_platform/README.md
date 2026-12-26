# media_platform

系統自己的 AAC 解碼器，包成 safe 的 API（Chromium 的 `media::AudioToolboxAudioDecoder` 在 macOS 上做的事）。它只解碼：壓縮的封包進來，聲音出去；不認得檔案格式、網頁和播放流程，只依賴系統的介面的綁定（`sanity.py deps` 檢查）。

目前只有 macOS 的，在其他平台上這個 crate 是空的。

系統的解碼器講 C，所以這個 crate 可以寫 `unsafe`，論證在 `soundness.md`。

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

- **一包進去，馬上出來一段**，每一段都一樣長：LC 是 1,024 個 frame，HE-AAC（兩種）是 2,048。
- **HE-AAC 的開頭**（和 `reset` 之後）系統少給 962 個 frame，這裡在前面補靜音，所以第一段也一樣長；FFmpeg 那一段幾乎是 0。
- **聲道照 WAVE 的順序**。系統給的是 AAC 的（中間的在最前面）。
- **每個 sample 都是有限的數**：壞的封包會讓系統給出無限大或 NaN，換成 0。沒有限制在 -1 到 1 之間。
- **封包壞了是 `InvalidData`**，後面的可能照樣解得出來，像從那裡重新開始。**`NotSupported` 是系統沒有這種的解碼器**：Main、SSR、LTP 和 960 個 frame 的 `AacFormat` 說不出來，由用的人擋；取樣率要在 8,000 到 96,000 之間；HE-AAC 沒有 3 個和 5 個聲道的。
- **解碼器不知道自己解的是不是它**：LC 的封包交給 HE-AAC 的解碼器照樣解得出來，取樣率是兩倍；反過來少了上半部的頻率。說是由一個聲道做成兩個的（`HighEfficiencyV2`），封包裡沒有的話兩個聲道都是那一個。
- **`of_packet` 怎麼看出來**：HE-AAC 的封包裡，做出上半部的資料放在 LC 的解碼器會跳過的地方。所以找封包裡每個長得像的地方，把它拿掉、把它的內容換掉，各用 LC 解一次，聲音都不變就是（一個檔案 1 到 3 ms）。封包一定要解得開。極少數 LC 的封包會剛好像（約兩萬個裡一個），聲音一樣，只是取樣率是兩倍。一個聲道的 HE-AAC 一律當成兩個，和 FFmpeg 一樣：第二個聲道有沒有要到解碼才知道。沒有解碼器的排法（3 個和 5 個聲道）只解下半部。
- **同樣的封包，每次解出來不一定每個 bit 相同**：最後一位的捨入和呼叫時堆疊的位置有關（差在 0.000001 以下）。有的檔案裡一部分只說「這裡是雜音」（PNS），每個解碼器自己產生，和 FFmpeg 的不同。

## 怎麼找到解碼器（macOS）

一般的程式用 `AudioConverter`。它要向別的 process 問系統和使用者裝了哪些解碼器，renderer 的 sandbox 不准；進去之前先問，問到的連線會一直留著，進去之後照樣有人回答，sandbox 就多了一個洞。所以這裡直接載入系統放解碼器的那個檔案（`AudioCodecs.component`），用 `AudioCodec.h` 公開的介面叫它，誰都不問：

- 載入要讀檔案，只能在進 sandbox 之前（`load`，約 1 ms）；之後建解碼器、解碼都不用別的東西。
- `AudioFileStream` 說得出封包是哪一種，但是它也要找別的 process，所以自己看（`src/sbr.rs`）。
- `AudioConverter` 會檢查、會幫忙轉換的都沒有了，由這個 crate 做：設定由讀懂的欄位重新組（不把檔案裡的 bytes 交給系統），永遠給解碼器最多會用到的空間。
- 產生解碼器的三個函式的名字寫在 `library.rs`，和那個檔案旁邊的 `Info.plist` 寫的一樣。換了名字就是沒有 AAC（`load` 回 `false`），測試會失敗。

## 測試

`cargo test -p media_platform`，只在 macOS 上有。整合測試在 `tests/it/`：

- `decode.rs`：三種和 FFmpeg 解出來的比，用 `media_ffmpeg` 的樣本；重設、從封包看出是哪一種、有哪些解碼器、好幾條 thread。
- `channels.rs`：每個聲道有自己的音，確認在對的位置。樣本在 `tests/samples/`，`make.py` 做的。
- `bad_data.rs`：改壞的封包、說錯的設定，只會有錯誤或一樣長的聲音；壞封包之後和從那裡重新開始一樣。
- `src/sbr.rs` 的單元測試：從封包找出上半部，用假的解碼器。
- `src/macos/decoder.rs` 的單元測試：解碼器只寫它該寫的那麼多，`soundness.md` 靠這件事。

在 renderer 的 sandbox 裡解：`cargo test -p shell --test it a_sound_is_decoded_in_the_sandbox`。
