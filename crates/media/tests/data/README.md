# 測試用的聲音和影片

左邊 440 Hz、右邊 1,000 Hz 的純音，0.4 秒，用 `ffmpeg` 8 做的（`mono.mp3` 是混成一個聲道的）：

```sh
T="sine=frequency=440:sample_rate=22050:duration=0.4,volume=0.8[a];sine=frequency=1000:sample_rate=22050:duration=0.4,volume=0.4[b];[a][b]join=inputs=2:channel_layout=stereo"
MP3="-c:a libmp3lame -bitexact -id3v2_version 0"
ffmpeg -filter_complex "$T" $MP3 -b:a 64k cbr.mp3
ffmpeg -filter_complex "$T" $MP3 -b:a 64k -write_xing 0 no-xing.mp3
ffmpeg -filter_complex "$T" -c:a libmp3lame -bitexact -q:a 5 -metadata title=x vbr.mp3
ffmpeg -filter_complex "$T" $MP3 -ac 1 -ar 44100 -b:a 48k mono.mp3
```

- `*.s16`：同名的 MP3 由 `ffmpeg` 解出來的樣子，`ffmpeg -i x.mp3 -f s16le x.s16`。
- `no-xing.mp3` 沒有說自己多長，也沒有說前後哪些是編碼器補的。

FLAC 和 Ogg 的是同樣的兩個音，不轉取樣率：

```sh
ffmpeg -filter_complex "$T" -c:a flac -bitexact stereo.flac
ffmpeg -filter_complex "$T" -c:a flac -bitexact -f ogg stereo-flac.oga
ffmpeg -filter_complex "$T" -c:a libvorbis -q:a 2 -bitexact stereo.oga
```

`surround.*` 是 5.1 的，每個聲道一個音（依照 `ffmpeg` 解出來的順序：500、700、300、100、1,100、1,300 Hz），0.2 秒：

```sh
for f in 300 500 700 100 1100 1300; do S="$S""sine=frequency=$f:sample_rate=48000:duration=0.2[c$f];"; done
S="$S[c300][c500][c700][c100][c1100][c1300]join=inputs=6:channel_layout=5.1"
ffmpeg -filter_complex "$S" -c:a flac -bitexact surround.flac
ffmpeg -filter_complex "$S" -c:a libvorbis -q:a 0 -bitexact surround.oga
```

`chirp.oga` 是一直往上的音，5 秒，一頁 0.2 秒，用來看拖曳到哪裡：

```sh
ffmpeg -f lavfi -i "aevalsrc='0.7*sin(2*PI*(200+300*t)*t)':d=5:s=22050" -c:a libvorbis -q:a -1 -bitexact -page_duration 200000 chirp.oga
```

Opus 的（`ffmpeg` 9.0.3，`$T` 和 `$S` 是上面的，`$T` 的取樣率改成 48000）。`narrow-opus.oga` 是最窄的那一種（SILK，8 kHz），解碼器會留著一些；`chirp-opus.oga` 只用 CELT，跳過去之後很快就和沒跳過的一樣：

```sh
O="-c:a libopus -bitexact"
ffmpeg -filter_complex "$T" $O -b:a 64k stereo-opus.oga
ffmpeg -filter_complex "$S" $O -mapping_family 1 -b:a 128k surround-opus.oga
ffmpeg -f lavfi -i "aevalsrc='0.5*sin(2*PI*200*t)*(0.6+0.4*sin(2*PI*3*t))':d=0.6:s=8000" $O -b:a 8k -application voip narrow-opus.oga
ffmpeg -f lavfi -i "aevalsrc='0.7*sin(2*PI*(200+300*t)*t)':d=5:s=48000" $O -b:a 24k -application lowdelay -page_duration 200000 chirp-opus.oga
```

AAC 在 MP4 裡的（同一個 `ffmpeg`，`$T` 的取樣率也是 48000）。`chirp-fragments.m4a` 是同樣的聲音分成 1 秒一段。`-aac_pns 0` 是不要用亂數代替雜音，不然跳過去之後聽到的和沒跳過的不會一樣：

```sh
A="-c:a aac -aac_pns 0 -bitexact"
ffmpeg -filter_complex "$T" $A -b:a 128k stereo.m4a
ffmpeg -filter_complex "$S" $A -b:a 384k surround.m4a
ffmpeg -f lavfi -i "aevalsrc='0.7*sin(2*PI*(200+300*t)*t)':d=5:s=22050" $A -b:a 24k chirp.m4a
ffmpeg -i chirp.m4a -c copy -bitexact -movflags +frag_keyframe+empty_moov+default_base_moof -frag_duration 1000000 chirp-fragments.m4a
```

有影像的是 `pictures.py` 做的（同一個 `ffmpeg`，只是裝起來，沒有重新編碼）。MP4 的：`crates/media_ffmpeg/tests/samples/h264.packets` 的 24 張（178×146，有 B-frame，第一張是 key frame）接兩次，一秒 24 張，和 `chirp.m4a` 開頭 2 秒的聲音。`pictures.mp4` 的目錄在最後，`pictures-fragments.mp4` 是分段的，一個 key frame 一段，最後有目錄（`mfra`）。`pictures.webm` 是 `vp9.packets` 的 24 張（177×145，第一張是 key frame）接兩次，和 `chirp-opus.oga` 開頭 2 秒的聲音。`grays.mp4` 是 `h264_grays.packets` 的 24 張（640×360，夠大，顯示卡會解；每張整張同一個灰，一張比一張亮），一秒，沒有聲音。`moving.mp4` 是 `h264_large.packets` 的 24 張（640×368 裡的 636×362，也夠大；有 B-frame，第 10 包是 key，跟著它的三張參考更早的畫面），一秒，沒有聲音。`moving.webm` 是 `vp9_hidden.packets` 的 24 張（640×360，也夠大；有不顯示的畫面和再放一次的，第 13 包是 key），一秒，沒有聲音：

```sh
python3 crates/media/tests/data/pictures.py
```

`grays.webm` 是 `grays.mp4` 的那 24 張換成 VP9，每一點都一樣（`-lossless 1`），給不分誰解的測試用：macOS 上 H.264 只有 GPU process 解得了。

```sh
ffmpeg -i grays.mp4 -c:v libvpx-vp9 -lossless 1 -g 24 -bitexact grays.webm
```

`flash-and-beep.mp4` 和 `.webm` 用來看影音對不對得上：3 秒的黑畫面（64×48，一秒 25 張）和靜音，從 0.52 秒起每 0.68 秒有一張白的，同一刻開始 0.1 秒的 1,000 Hz，共 4 次：

```sh
FLASH="gte(T,0.5)*lt(mod(T-0.5,0.68),0.04)"; BEEP="gte(t,0.52)*lt(mod(t-0.52,0.68),0.1)"
flash_and_beep() {
  ffmpeg -f lavfi -i "color=black:s=64x48:r=25:d=3,format=yuv420p,geq=lum='16+219*$FLASH':cb=128:cr=128" \
    -f lavfi -i "aevalsrc='0.6*sin(2*PI*1000*t)*$BEEP':s=48000:d=3" -b:v 100k -g 25 -bitexact "$@"
}
flash_and_beep -c:v libvpx-vp9 -c:a libopus -b:a 24k flash-and-beep.webm
flash_and_beep -vn -c:a aac -b:a 64k beep.m4a
ffmpeg -i flash-and-beep.webm -i beep.m4a -map 0:v -map 1:a -c copy -bitexact flash-and-beep.mp4
```
