# RFC 0153 的原型（不合併）

回答 `../README.md` 選做法 A 還是 B 之前的問題（「已決定的事項」第 2 條）：frame 是 `dom` 的 GC 物件、host 的物件留在 heap 外面時，`create_child` 和 `swap_local_to_remote` 借用寫不寫得順。結論和沒有涵蓋的在 `../details.md` 的「原型」。

- `prototype.patch`：對 `main` 的 `d464fa3f`（2026-12-03）的 patch。在乾淨的工作目錄 `git apply rfcs/0153-shared-frame-tree/prototype/prototype.patch` 套上，`git apply -R` 拿掉。
- 跑過的：`cargo test -p dom_js --test it`、`cargo test -p renderer -p shell`（2026-12-03，Linux）。patch 裡標 `PROTOTYPE check` 的 `assert!` 在這兩個操作每次執行時拿 heap 上的樹和舊的表對照，不一致就 panic。

這份 RFC 做完、結論都在文件裡之後可以刪掉。
