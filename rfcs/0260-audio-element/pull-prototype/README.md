# 「要了才給」的原型（不合併）

RFC 0260 已決定的事項第 6 條：Browser 要下一段聲音時，renderer 來不來得及答。用 `crates/ipc` 真的通道和兩個 process，不出聲、不解碼，不用喇叭和麥克風。獨立的 Cargo 專案，不在 machopo 的 workspace 裡。結果寫在 `../progress.md` 的 1d。

**在 macOS 和 Windows 上要跑的**：接電源，關掉別的在忙的程式，在這個資料夾裡依序跑三次，每次約 22 秒。`--busy` 給邏輯核心的數量，再給它的三倍（下面是 24 條的機器）；跑的時候電腦會頓。

```sh
cp ../../../Cargo.lock .
cargo run --release -- --seconds 20
cargo run --release -- --seconds 20 --busy 24
cargo run --release -- --seconds 20 --busy 72
```

看 `own process`、`40 ms` 那一列的 `not in time`：要是 0，`worst` 離 40 ms 越遠越好。把三次印出來的整段貼進 `../progress.md` 的 1d，連同日期、機器、系統版本。

- `shared`：和別的大訊息走同一條通道。`own process`：那個 process 只有聲音一條通道，沒有別的訊息。
- 只有 Windows 有的：`highest` 和 `critical`，兩個 process 裡要、答、讀通道的 thread 都提高優先權（`SetThreadPriority`）。
- 只有 Linux 有的：`second`（同一個 process 的第二條通道，實際要做的樣子）、優先權（請 `rtkit`）、`socket`（Chromium 的 `SyncSocket` 那一種）。Linux 上兩次之間隔 20 秒以上，不然 `rtkit` 會拒絕（印出 `refused`，那一列就不準）。
- 每一列是從該要的時間算起，Browser 那條 thread 自己晚了多少也在裡面（`host late` 是最晚的一次）。
