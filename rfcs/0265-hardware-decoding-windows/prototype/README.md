# RFC 0265 的原型（不合併）

回答開始寫 RFC 之前的三個問題：machopo 的 GPU process 的 sandbox 裡能不能用顯示卡解影片、用哪一套 API、解好的畫面 Viz 的 wgpu device 能不能直接取樣。答案和數字在 `../details.md` 的「實測紀錄」。這份 RFC 做完之後整個資料夾可以刪掉。

> **會讓顯示卡的影片引擎當掉**：2026-12-24 在一張 AMD 的卡上跑到整台電腦都不能用硬體解碼，要重新開機。一次只跑一個；`mf12` 和 16 × 16 的影片不要跑（兩個都是還沒排除的懷疑，`../details.md` 的「顯示卡當掉的經過」）。重開機之後 `ff11` 和 `ff12` 都試過，沒有事，`multi` 的好幾個同時也是。跑之前先存好別的工作，用 `guard.py` 跑。解出來的雜湊都不對、又沒有錯誤時，多半是引擎已經壞了。用現成的 `ffmpeg` 確認，兩行印的要一樣：
>
> ```sh
> ffmpeg -v error -i a.mp4 -frames:v 5 -an -vf format=yuv420p -f md5 -
> ffmpeg -v error -hwaccel d3d11va -hwaccel_output_format d3d11 -i a.mp4 -frames:v 5 -an -vf hwdownload,format=nv12,format=yuv420p -f md5 -
> ```

## 檔案

- `Cargo.toml`、`build.rs`、`src/`：量的程式 `hwprobe`，自己一個 workspace。
  - `main.rs`：照 GPU process 的順序進 sandbox（`sunaba`）、解、量；`--decoders` 是一個 process 裡同時好幾個。
  - `gpu.rs`：Viz 的那一半。照 `viz::gpu_context` 開 wgpu 的 device，把 NV12 的 texture 包成 wgpu 的，取樣、讀回來算雜湊。
  - `ff.rs`：FFmpeg 的軟體解碼、D3D11VA、D3D12VA。`mf.rs`：Media Foundation。`share.rs`：D3D11 的 device、複製、兩個 device 共用的 texture 和 fence。
  - `caps.rs`：驅動說它解得了什麼。`stats.rs`：CPU、記憶體、載入了哪些 DLL。`clip.rs`：讀封包、算雜湊。
  - `bin/multi/`：第二個程式 `multi`，好幾個解碼器同時。每個一條 thread、共用一個 FFmpeg 的 device、在 CPU 上等一張做完、和軟體解的逐張比。`../details.md` 的「重開機之後，兩種各試一輪」是它跑的。
  - `bin/sizes.rs`：第三個程式 `sizes`，問驅動各種大小的解碼器要多少顯示卡記憶體。只問，不建解碼器、不解碼，隨時可以跑。
- `guard.py`：一次只讓一個跑，跑完看 Windows 的錯誤報告，再用現成的 `ffmpeg` 核對影片引擎還好；有一次不對，之後就什麼都不跑。
- `packets.py`：把影片檔拆成 `hwprobe` 讀的封包（用 `ffprobe` 和 `ffmpeg`）。
- `grempreg.patch`：對 fork `grempreg` 的 `3ac2f082e0` 的 patch，多編 D3D11VA 和 D3D12VA。

## 怎麼跑

在 Git Bash 裡，`nasm` 和 `make` 在 `PATH` 上（fork 的 `README.machopo.md` 的「Building」）。`<外面>` 是 repo 以外的資料夾。

1. FFmpeg：另外 clone 一份 fork，`git apply` 這個 patch，`python machopo/build.py`。
2. `GREMPREG=<fork>/machopo/out/grempreg-x86_64-pc-windows-msvc CARGO_TARGET_DIR=<外面>/target cargo build --release --features ffmpeg`
3. 影片，例如 1080p 的那一部：

   ```sh
   ffmpeg -f lavfi -i "testsrc2=size=1920x1080:rate=60:duration=5,noise=alls=8:allf=t" -pix_fmt yuv420p \
     -c:v libx264 -preset veryfast -profile:v high -b:v 8M -maxrate 10M -bufsize 16M -g 120 -bf 2 h264_1080p60.mp4
   python packets.py h264_1080p60.mp4 h264_1080p60.pk
   ```

   4K 的是 `size=3840x2160`、`duration=3`、`-preset ultrafast -b:v 40M -maxrate 50M -bufsize 60M -g 120`；VP9 的是 `-c:v libvpx-vp9 -deadline realtime -cpu-used 8 -row-mt 1 -b:v 6M -g 120`。
4. `hwprobe <方式> <封包的檔案> [選項]`。方式：`cpu`、`ff11`、`ff12`、`mf11`、`mf12`、`mfcpu`、`caps`（只問驅動）。

| 選項 | 做什麼 |
| --- | --- |
| `--check` | 每一張讀回來算雜湊，和 `cpu --check` 的比 |
| `--draw` | 每一張畫到一張 texture，不讀回來（量時間用） |
| `--take=copy`、`--take=as-is` | D3D11 的畫面複製一次，或原樣給 D3D12 |
| `--sandbox` | 在和 GPU process 一樣的 sandbox 裡 |
| `--warm=decoder`、`--warm=load` | 降權之前先真的解一次，或只載入 DLL |
| `--hold=N`、`--extra=N` | 拿著 N 張不還；解碼器多配 N 張 |
| `--pace` | 照播放的速度 |
| `--flush` | 解 100 包之後清空，再從頭 |
| `--decoders=N` | 一個 process 裡同時 N 個 |
| `--validate`、`--warp` | D3D12 的除錯層；沒有 GPU 的 device |

例如 `hwprobe ff11 h264_1080p60.pk --take=copy --check --sandbox --warm=decoder`。

5. `multi <ff11|ff12> <幾個> <封包的檔案，用逗號接好幾個> [選項]`，永遠在 sandbox 裡（`--out` 不在），解 `--seconds` 秒（預設 5）：

| 選項 | 做什麼 |
| --- | --- |
| `--pace`、`--every=N` | 照播放的速度；每 N 張比一張，0 是不比 |
| `--switch` | 每個解碼器輪流解所有的檔案（中途換大小） |
| `--churn=N` | 每 N 包換一個新的解碼器 |
| `--processes=N`、`--mixed` | N 個程式同時；單數的用另一種 API |
| `--bad=<seed>` | 先弄壞封包：改幾個 bit、截斷、蓋掉一段、整包丟掉 |
| `--hold=N`、`--by-level` | 拿著 N 張；D3D11 的 texture 照影片的 level 配 |

   用 `guard.py` 跑，在 repo 以外的資料夾：`python <這裡>/guard.py h264_1080p60.mp4 60 <外面>/target/release/multi ff12 8 h264_1080p60.pk`。

不照規則寫的：沒有測試、`unsafe` 沒有寫理由、錯誤多半直接 panic。正式做時重寫，不從這裡搬。
