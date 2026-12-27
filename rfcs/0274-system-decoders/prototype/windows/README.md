# Media Foundation 的 AAC 和 H.264（原型，不合併）

在 machopo 的 renderer 和 GPU process 的 sandbox 設定裡（`sunaba`），用 Windows 的 Media Foundation 解 AAC 和 H.264，看能不能用、對不對、要多少 CPU。結果寫在 [`../../details.md`](../../details.md)。有兩個程式：

- `mfprobe`：只用 CPU。不給解碼器任何顯示卡，也要它不要自己找，所以不碰顯示卡，隨時可以跑。
- `mfgpu`：H.264 用顯示卡解。`--api=12` 用 Viz 的 D3D12 device（Ladybird 的做法），`--api=11` 用旁邊另一個 D3D11 device，解好的複製到兩邊都打得開的 texture（Firefox 的做法）。一定要寫是哪一種。

> **`mfgpu --api=12` 讓顯示卡的影片引擎當掉過兩次**，都是 2026-12-27，在同一張 AMD 的卡上：第一次還沒有「換大小之前先收完」（`settle`），第二次有，但是有幾部影片的封包是弄壞的。當掉之後整台電腦的硬體解碼都壞了，要重新開機。`--api=11` 在同一張卡上跑過 35 次，沒有當掉，包括弄壞的封包；別的顯示卡兩種都沒有試過。除非先問過電腦的主人、存好別的工作，不要跑（`--share` 不解影片，可以跑）。一次只跑一個，用 RFC 0265 的 `guard.py`（commit `fcb2db10` 的 `rfcs/0265-hardware-decoding-windows/prototype/`）跑，它一看到不對就不再跑下一個；它自己也會用顯示卡解五張來核對。寬或高不到 144 的影片不要跑（Ladybird 記著驅動會讓 device 消失）。

`unsafe` 沒有寫理由，也沒有測試：正式做的時候在 `media_platform` 重寫，不是搬過去。

## 檔案

- `src/main.rs`：起一個 sandbox 裡的 process、解一段、印出結果；`--fuzz` 改壞封包。
- `src/mf.rs`：兩種解碼器。直接向系統的 DLL 要，不經過 COM。
- `src/clip.rs`、`src/stats.rs`：讀 `.pk`、改壞、CPU 和記憶體。
- `src/bin/compare.rs`：兩段聲音差多少。
- `src/bin/mfgpu.rs`：用顯示卡解的那一個，每張讀回來和 CPU 解的比。`src/eleven.rs` 是 D3D11 的 device、複製和共用的 texture。`src/many.rs` 是它的 `--many`：好幾個解碼器同時、弄壞的封包。封包先經過正式程式的 `media_base::H264Stream`，它擋掉的不會到解碼器。
- `packets.py <影片或 .packets> <out.pk> [--video|--audio]`：拆成封包。`join.py <out.pk> <in.pk>...`：接起來，試中途換大小。
- `aac.py`、`h264.py <執行檔的資料夾> <工作資料夾>`：做出各種檔案，和 `ffmpeg`（也只用 CPU）解的比。
- `build.rs`：把 `user32` 那些 DLL 延後載入。直接連結的話，renderer 的 sandbox 裡起不來。

## 怎麼跑

要有 `ffmpeg` 和 `ffprobe`，它的 H.264 編碼器是 x264。

```sh
cargo build --release
python aac.py target/release work/aac
python h264.py target/release work/h264
python packets.py clip.mp4 clip.pk --video
target/release/mfprobe clip.pk --sandbox=renderer --warm=load --no-start --threads=1 --out=clip.yuv
```

`mfprobe` 常用的選項：

| 選項 | 做什麼 |
| --- | --- |
| `--sandbox=renderer`、`gpu` | 用哪一種設定；不寫就沒有 sandbox |
| `--warm=none`、`load`、`start`、`decoder`、`used` | 降權之前先做到哪一步：什麼都不做、載入 DLL、`MFStartup`、建一個、解一點 |
| `--no-start`、`--com` | 不叫 `MFStartup`；解碼器用 COM 要 |
| `--threads=N`、`--no-low-latency`、`--decoders=N`、`--pace=30` | 幾條 thread、不開低延遲、同時幾個、照播放的速度 |
| `--flush=N`、`--break=N`、`--packets=N` | 解 N 包之後從頭、第 N 包是壞的、只解前 N 包 |
| `--fuzz=N`、`--seed=N`、`--head`、`--built-config` | 改壞 N 次、只改每包的開頭、設定換成別種合法的 |
| `--fill=N`、`--all`、`--leave` | 先把輸出的空間填滿 N、連沒顯示的部分也寫出來、不把畫面複製出來 |

`mfgpu <影片.pk> --api=11`（或 `12`）預設就在 GPU process 的 sandbox 裡，一定開低延遲。選項：`--no-start`（降權之前不叫 `MFStartup`，會卡住）、`--warm=load`、`decoder`、`kept`（降權之前載入 DLL、建一個再丟掉、建一個留著用）、`--decoding=1`、`2`（還有這麼多張沒解完時先等）、`--hold=N`、`--extra=N`（拿著幾張、多配幾張 texture）、`--pace=`、`--packets=`、`--flush=`、`--leave`（不讀回來）、`--patience=N`（幾秒沒做完就自己結束）、`--out=`。只給 `--api=11` 的：`--share`（不解影片，只試複製到共用的 texture 對不對）、`--keep`（換大小時留著同一個解碼器；不寫就照 Firefox，收完之後換一個新的）。

加上 `--many`：`--decoders=N`、`--apart=N`（幾個同時，各從相隔 N 個的 key frame 開始）、`--rounds=N`、`--damage=drop`、`slice`、`head`、`cut`、`piece`、`sets`、`any`、`all`（弄壞哪裡）、`--every=N`（平均每 N 包壞一包）、`--seed=N`、`--whole=N`（前 N 個解碼器的不弄壞）。弄壞的那幾種之後會再解一次完整的：`--rest=N`（先等 N ms）、`--again=N`（多解幾次）、`--look`（哪裡不一樣）。`--cpu`：同一串弄壞的封包改給 CPU 的解碼器，不用顯示卡解，看不一樣是不是本來就會。
