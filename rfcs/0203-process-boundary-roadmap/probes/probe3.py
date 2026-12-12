"""What a page's own state, and a response's head, make a browser hold.

Run as: python3 probe3.py <repo> <machopo|chromium> <case> [seconds]
Cases:
  header  <script src> of a response whose one header is 256 MiB long
  state   a page that grows what the browser keeps for it, a step at a time
          (window.stage names the step); the browser's RSS at each step
"""

import json
import os
import re
import socket
import sys
import tempfile
import threading
import time
from pathlib import Path

REPO = Path(sys.argv[1])
BROWSER = sys.argv[2]
CASE = sys.argv[3]
SECONDS = int(sys.argv[4]) if len(sys.argv) > 4 else 60

sys.path.insert(0, str(REPO / "scripts" / "bench"))
import common  # noqa: E402

MIB = 1 << 20
note = {"header": "nothing sent"}
seen: list[str] = []

STATE = r"""<!doctype html><title>state</title><body><script>
const MIB = 1 << 20;
window.results = {}; window.stage = 'start';
const sleep = ms => new Promise(r => setTimeout(r, ms));
async function step(name, run, seconds = 15) {
  window.stage = name;
  await sleep(1500);
  let value;
  try {
    value = await Promise.race([Promise.resolve().then(run),
        new Promise(r => setTimeout(() => r('NEVER SETTLED in ' + seconds + ' s'), seconds * 1000))]);
  } catch (e) { value = 'threw: ' + e; }
  window.results[name] = String(value);
  await sleep(2500);
}
const big = mib => 'a'.repeat(mib * MIB);
function frameSays(mib) {
  return new Promise(done => {
    const frame = document.getElementById('other');
    const heard = e => { removeEventListener('message', heard); done(e.data); };
    addEventListener('message', heard);
    frame.contentWindow.postMessage(new Uint8Array(mib * MIB).buffer, '*');
  });
}
function many(storage) {
  let stored = 0;
  try { for (let i = 0; i < 20; i++) { storage.setItem('k' + i, big(8)); stored += 8; } }
  catch (e) { return stored + ' MiB of text kept, then ' + e.name; }
  return stored + ' MiB of text kept, no error';
}
(async () => {
  const frame = document.createElement('iframe'); frame.id = 'other';
  frame.src = 'http://localhost:' + location.port + '/echo.html';
  window.results['cross-site iframe load event'] = await Promise.race([new Promise(r => { frame.onload = () => r('fired'); document.body.append(frame); }), sleep(8000).then(() => 'NOT FIRED in 8 s')]);
  await step('postMessage 50 MiB to a cross-site iframe', () => frameSays(50));
  await step('postMessage 200 MiB to a cross-site iframe', () => frameSays(200));
  await step('IndexedDB put 200 MiB', () => new Promise((done, fail) => {
    const open = indexedDB.open('probe', 1);
    open.onupgradeneeded = () => open.result.createObjectStore('s');
    open.onerror = () => fail(open.error);
    open.onsuccess = () => {
      const tx = open.result.transaction('s', 'readwrite');
      tx.objectStore('s').put(new Uint8Array(200 * MIB), 'k');
      tx.oncomplete = () => done('stored'); tx.onerror = tx.onabort = () => done('failed: ' + (tx.error && tx.error.name));
    };
  }));
  await step('sessionStorage 20 x 8 MiB', () => many(sessionStorage));
  await step('localStorage 20 x 8 MiB', () => many(localStorage));
  await step('3000 cookies of 4000 bytes', () => {
    for (let i = 0; i < 3000; i++) document.cookie = 'c' + i + '=' + 'v'.repeat(4000) + '; path=/';
    return document.cookie.split('; ').length + ' cookies read back';
  });
  await step('history.pushState 20 x 8 MiB', () => {
    let pushed = 0;
    try { for (let i = 0; i < 20; i++) { history.pushState(big(8), '', '?s=' + i); pushed += 8; } }
    catch (e) { return pushed + ' MiB pushed, then ' + e.name; }
    return pushed + ' MiB pushed, no error';
  });
  await step('window.name of 100 MiB', () => { window.name = big(100); return window.name.length / MIB + ' MiB read back'; });
  await step('document.title of 100 MiB', () => { document.title = big(100); return document.title.length / MIB + ' MiB read back'; });
  await step('location.hash of 100 MiB', () => { location.hash = big(100); return location.hash.length / MIB + ' MiB read back'; });
  window.stage = 'done';
})();
</script>"""

ECHO = ("<!doctype html><script>addEventListener('message', e => parent.postMessage("
        "e.data ? 'the frame got ' + e.data.byteLength / (1 << 20) + ' MiB' : 'the frame got null', '*'));"
        "addEventListener('messageerror', () => parent.postMessage('the frame got messageerror', '*'));</script>")

if os.environ.get("NO_HASH"):
    STATE = "\n".join(line for line in STATE.split("\n") if "location.hash of" not in line)
if os.environ.get("HASH_MIB"):
    keep = ("await step('location.hash", "const frame", "frame.src", "window.results['cross-site")
    lines, inside = [], False
    for line in STATE.split("\n"):
        if line.startswith("(async () => {"):
            inside = True
            lines.append(line)
        elif inside and line.strip().startswith("await step(") and "location.hash" not in line:
            continue
        elif inside and (line.strip().startswith(("const frame", "frame.src", "window.results['cross-site"))):
            continue
        else:
            lines.append(line)
    STATE = "\n".join(lines).replace("location.hash of 100 MiB", "location.hash of " + os.environ["HASH_MIB"] + " MiB").replace("location.hash = big(100)", "location.hash = big(" + os.environ["HASH_MIB"] + ")")
HASH = ("<!doctype html><title>hash</title><script>window.results = {}; window.stage = 'start';"
        "setTimeout(() => { const mib = %s; window.stage = 'location.hash of ' + mib + ' MiB';"
        "setTimeout(() => { try { location.hash = 'a'.repeat(mib << 20);"
        "window.results['hash'] = location.hash.length / (1 << 20) + ' MiB read back'; }"
        "catch (e) { window.results['hash'] = 'threw: ' + e; }"
        "setTimeout(() => { window.stage = 'done'; }, 6000); }, 1500); }, 500);</script>") % os.environ.get("HASH_MIB", "4")
PAGES = {
    "hash": HASH,
    "header": '<!doctype html><title>header</title><script src="/bigheader"></script>',
    "state": STATE,
    "echo": ECHO,
}


def serve(listener: socket.socket) -> None:
    def one(conn: socket.socket) -> None:
        try:
            while True:
                request = b""
                while b"\r\n\r\n" not in request:
                    piece = conn.recv(65536)
                    if not piece:
                        return
                    request += piece
                path = request.split(b" ", 2)[1].decode()
                seen.append(path[:40])
                if path.startswith("/bigheader"):
                    done = 0
                    try:
                        conn.sendall(b"HTTP/1.1 200 OK\r\nContent-Type: text/javascript\r\nX-Big: ")
                        block = b"a" * MIB
                        while done < 256 * MIB:
                            conn.sendall(block)
                            done += MIB
                            note["header"] = f"{done // MIB} MiB of the header sent, connection still open"
                        conn.sendall(b"\r\nContent-Length: 0\r\n\r\n")
                        note["header"] = "all 256 MiB of the header sent, and the response ended"
                    except OSError:
                        note["header"] = f"the browser closed the connection after {done // MIB} MiB of the header"
                    return
                body = PAGES.get(path.split("?")[0].strip("/").split(".")[0], "<!doctype html>").encode()
                conn.sendall(b"HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: "
                             + str(len(body)).encode() + b"\r\n\r\n" + body)
        except OSError:
            pass

    while True:
        conn, _ = listener.accept()
        threading.Thread(target=one, args=(conn,), daemon=True).start()


def rss(pid: int) -> int:
    try:
        for line in Path(f"/proc/{pid}/status").read_text().splitlines():
            if line.startswith("VmRSS:"):
                return int(line.split()[1]) * 1024
    except OSError:
        pass
    return 0


def children(root: int) -> dict[str, int]:
    parents = {}
    for entry in os.listdir("/proc"):
        if entry.isdigit():
            try:
                parents[int(entry)] = int(Path(f"/proc/{entry}/stat").read_text().rsplit(")", 1)[1].split()[1])
            except (OSError, IndexError):
                pass
    found, frontier, by_kind = [], [root], {}
    while frontier:
        parent = frontier.pop()
        for pid, ppid in parents.items():
            if ppid == parent:
                found.append(pid)
                frontier.append(pid)
    for pid in found:
        try:
            args = re.split(rb"[\0 ]", Path(f"/proc/{pid}/cmdline").read_bytes())
        except OSError:
            continue
        name = next((a[7:].decode() for a in args if a.startswith(b"--type=")), "other")
        if name == "utility":
            name = next((a.split(b".")[-1].decode() for a in args if a.startswith(b"--utility-sub-type=")), name)
        by_kind[name] = by_kind.get(name, 0) + rss(pid)
    return by_kind


def main() -> None:
    listener = socket.create_server(("0.0.0.0", 0))
    port = listener.getsockname()[1]
    threading.Thread(target=serve, args=(listener,), daemon=True).start()
    url = f"http://127.0.0.1:{port}/{CASE}.html"
    profile = tempfile.mkdtemp(prefix="probe-profile-")
    log = open(os.path.join(profile, "browser.log"), "wb")
    if BROWSER == "machopo":
        import subprocess

        process, to_browser, from_browser = common.start_with_pipe(
            [str(REPO / "target" / "debug" / "machopo"), "--remote-debugging-pipe", "--headless",
             "--user-data-dir", profile],
            stdin=subprocess.DEVNULL, stdout=log, stderr=log)
        pipe = common.CdpPipe(process, to_browser, from_browser)
    else:
        pipe = common.ChromePipe(
            ["--headless=new", "--no-first-run", "--disable-gpu", f"--user-data-dir={profile}", "about:blank"],
            binary=Path("/usr/bin/chromium-browser"))
    try:
        root = pipe.process.pid
        session = pipe.navigate(url)
        print(f"# {BROWSER} {CASE}: MiB")
        steps: dict[str, list[int]] = {}
        order: list[str] = []
        step = "start"
        for second in range(SECONDS + 1):
            if CASE in ("state", "hash"):
                try:
                    step = pipe.call("Runtime.evaluate", {"expression": "window.stage", "returnByValue": True},
                                     session, timeout=3)["result"].get("value") or step
                except RuntimeError:
                    pass
            kinds = children(root)
            row = [rss(root), kinds.get("renderer", 0), kinds.get("NetworkService", 0), kinds.get("StorageService", 0)]
            if step not in steps:
                steps[step] = [row, row]
                order.append(step)
            steps[step][1] = [max(a, b) for a, b in zip(steps[step][1], row)]
            if CASE in ("state", "hash"):
                print(f"{second:>3} browser={row[0] // MIB} renderers={row[1] // MIB}  {step}", flush=True)
            if CASE == "header":
                print(f"{second:>3} browser={row[0] // MIB} renderer={row[1] // MIB} network={row[2] // MIB}  {note['header']}",
                      flush=True)
            if pipe.process.poll() is not None:
                print("# the browser ended")
                break
            if step == "done":
                break
            time.sleep(1)
        if CASE in ("state", "hash"):
            print("# requests the server saw:", seen)
            print(f"{'step':<44} {'browser':>13} {'renderers':>13} {'network':>9} {'storage':>9}   (at the step's start -> its peak)")
            for name in order:
                first, peak = steps[name]
                cells = [f"{a // MIB}->{b // MIB}" for a, b in zip(first, peak)]
                print(f"{name:<44} {cells[0]:>13} {cells[1]:>13} {cells[2]:>9} {cells[3]:>9}")
            try:
                results = json.loads(pipe.evaluate("JSON.stringify(window.results)", session))
                for name, value in results.items():
                    print(f"#   {name:<44} {value}")
            except RuntimeError as error:
                print("# results unreadable:", error)
    finally:
        pipe.close(grace=5)
        log.close()
        print(f"# log: {profile}/browser.log")


main()
