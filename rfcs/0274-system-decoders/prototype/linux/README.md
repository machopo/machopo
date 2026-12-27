# 系統的 `libavcodec`（原型，不合併）

在 machopo 的 renderer 的 sandbox 設定裡（`sunaba`，設定由 `build.rs` 從 `renderer_sandbox.rs` 抄出來），用 Linux 上裝的 `libavcodec` 解 H.264，只用 CPU，看能不能用、對不對、要多少時間和記憶體。結果寫在 [`../../details.md`](../../details.md) 的「系統的 `libavcodec`：原型」。

`unsafe` 沒有寫理由，也沒有測試：正式做的時候重寫，不是搬過去。

- `src/av.rs`：找 60 到 63 版的 `libavcodec`，用四版都一樣的那幾個欄位。
- `src/main.rs`：進 sandbox 之前載入，在裡面解，印出時間、記憶體和結果。
- `src/clip.rs`：讀 `.pk`，和 `../windows/` 的同一份。`.pk` 用 `../windows/packets.py` 做。

```sh
cargo build --release
python ../windows/packets.py clip.mp4 clip.pk --video
target/release/avprobe clip.pk --threads=3 --out=clip.yuv
```

選項：`--warm=none`、`load`、`open`（進 sandbox 之前做到哪一步）、`--no-sandbox`、`--threads=N`、`--versions=63,62`、`--decoder=名稱`、`--packets=N`、`--fuzz=N`、`--seed=N`（改壞 N 個封包，再從頭解一次）、`--out=`（寫出 I420）。

Fedora 上比完整的 FFmpeg：不用安裝，把 RPM Fusion 的 `libavcodec-freeworld` 和它要的 `x264-libs`、`x265-libs`、`vvenc-libs` 下載下來解開，用 `LD_LIBRARY_PATH` 指過去。
