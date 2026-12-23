# 測試用的聲音檔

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
