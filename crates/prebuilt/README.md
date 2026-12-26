# prebuilt

給 build script 用的：連結我們的 fork 的 CI 編好的靜態函式庫。`media_ffmpeg`（FFmpeg，`grempreg`）和 `gl_angle`（ANGLE，`mangle`）的 `build.rs` 用它，machopo 執行時沒有它。

```rust
fn main() {
    // 每個都在它叫的前面。
    prebuilt::link("mangle", include_str!("mangle.txt"), &["mangle"]);
}
```

- **`<fork>.txt`** 放在 `build.rs` 旁邊：`github.com/machopo/<fork>` 的哪一個 release，和每個檔案的 SHA-256。用 `scripts/ci.py`（`ffmpeg`、`angle`）改，不手改。
- **下載一次**，放在 cargo 的資料夾（`~/.cargo/.<fork>/`），每次解開之前都比對 SHA-256。不符、下載失敗、沒有這個平台都停下來，不換成別的版本。要有系統的 `curl`。
- **`<FORK>_DIR`**（`GREMPREG_DIR`、`MANGLE_DIR`）指到 fork 的 `machopo/build.py` 留下的資料夾時用那一份，不下載也不驗證：改 fork 的時候，或在沒有編好的平台上用。
- **綁定**在編譯那個 crate 時的環境變數 `<FORK>_BINDINGS` 說的地方。`link.txt` 列的系統函式庫也一起連結。
- fuzzer（`--cfg fuzzing`）連結帶檢查的那一份（`<fork>-<平台>-fuzz`）；沒有的平台連結平常的，建置時有警告。

測試是 `cargo test -p prebuilt`，用本機的資料夾代替 GitHub。
