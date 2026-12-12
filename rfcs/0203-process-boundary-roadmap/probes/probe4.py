"""Cases the first rounds missed: queue limits, release on cancel, counts.

Run as: python3 probe4.py <repo> <machopo|chromium> <case> [seconds]
Environment: BINARY (the machopo to run), NOFILE (the browser's fd limit,
set once it has started), N (how many, for the cases that count), KILL_AT
(second at which the harness kills the renderer), MIB_EACH.
Prints once a second: the browser's RSS, fds and threads, the renderers'
RSS, the server's open connections and what it sent and received.
"""

import json
import os
import re
import select
import signal
import socket
import subprocess
import sys
import tempfile
import threading
import time
import urllib.parse
from pathlib import Path

REPO = Path(sys.argv[1])
BROWSER = sys.argv[2]
CASE = sys.argv[3]
SECONDS = int(sys.argv[4]) if len(sys.argv) > 4 else 40
N = int(os.environ.get("N", "0"))
KILL_AT = int(os.environ.get("KILL_AT", "0"))

sys.path.insert(0, str(REPO / "scripts" / "bench"))
import common  # noqa: E402

MIB = 1 << 20
BLOCK = bytes(MIB)
lock = threading.Lock()
state = {"open": 0, "accepted": 0, "sent": 0, "got": 0, "stage": "start"}
reported: dict[str, str] = {}
events: list[str] = []
began = [time.monotonic()]


def event(text: str) -> None:
    with lock:
        events.append(f"t={time.monotonic() - began[0]:.1f}: {text}")


PRELUDE = r"""<!doctype html><title>probe</title><body><script>
const MIB = 1 << 20; window.R = {};
const report = (k, v) => fetch('/report?k=' + encodeURIComponent(k) + '&v=' + encodeURIComponent(String(v))).catch(() => {});
const stage = s => report('stage', s);
const sleep = ms => new Promise(r => setTimeout(r, ms));
const within = (p, s) => Promise.race([Promise.resolve(p).catch(e => 'threw: ' + e), sleep(s * 1000).then(() => 'NEVER SETTLED in ' + s + ' s')]);
const result = async (k, v) => { window.R[k] = String(v); await report(k, v); };
const upload = (mib, tag) => fetch('/sink?' + tag, {method: 'POST', body: new Uint8Array(mib * MIB)}).then(r => r.text()).then(t => 'server got ' + t);
const image = (mib, tag, extra = '') => new Promise(done => { const i = new Image();
  i.onload = () => done('load'); i.onerror = () => done('error'); i.src = '/big?mib=' + mib + '&id=' + tag + extra; window.lastImage = i; });
"""

body_idb = r"""const idbrun = async (who) => { const db = await new Promise((ok, no) => { const r = indexedDB.open('d'); r.onupgradeneeded = () => r.result.createObjectStore('s'); r.onsuccess = () => ok(r.result); r.onerror = () => no(r.error); });
  let done = 0, aborted = 0, first = '';
  for (let i = 0; i < 40; i++) { await new Promise(next => { let tx; try { tx = db.transaction('s', 'readwrite'); } catch (e) { aborted++; first = first || ('threw ' + e.name); next(); return; }
      const until = performance.now() + 100; const spin = () => { if (performance.now() < until) { tx.objectStore('s').put(i, 'k').onsuccess = spin; } };
      spin(); tx.oncomplete = () => { done++; next(); }; tx.onabort = () => { aborted++; first = first || ('abort ' + (tx.error && tx.error.name)); next(); }; }); }
  await report(who + ': transactions completed / aborted', done + ' / ' + aborted + (first ? ' (first: ' + first + ')' : '')); };
"""
PAGES = {
    "up3": """(async () => { await stage('3 uploads of 100 MiB at once');
  const all = await Promise.all([0, 1, 2].map(i => within(upload(100, 'i=' + i), 40)));
  await result('3 uploads of 100 MiB at once', all.join(' | '));
  await result('a small fetch afterwards', await within(fetch('/tiny').then(r => r.text()), 10));
  await stage('done'); })();""",
    "down4": """(async () => { await stage('4 images of 100 MiB at once');
  const all = await Promise.all([0, 1, 2, 3].map(i => within(image(100, 'd' + i), 60)));
  await result('4 images of 100 MiB at once', all.join(' | '));
  await result('a small fetch afterwards', await within(fetch('/tiny').then(r => r.text()), 10));
  await stage('done'); })();""",
    "down": """(async () => { const n = %(n)d, mib = %(mib)d; await stage(n + ' images of ' + mib + ' MiB at once');
  const all = await Promise.all([...Array(n).keys()].map(i => within(image(mib, 'd' + i), 90)));
  await result(n + ' images of ' + mib + ' MiB at once', all.join(' | '));
  await result('a small fetch afterwards', await within(fetch('/tiny').then(r => r.text()), 10));
  await stage('done'); })();""",
    "threshold-up": """(async () => { for (const mib of [60, 64, 68, 100, 120, 126, 127, 128, 129, 136]) {
    await stage('upload ' + mib + ' MiB'); await result('upload ' + mib + ' MiB', await within(upload(mib, 'm=' + mib), 20)); }
  await stage('done'); })();""",
    "threshold-down": """(async () => { for (const mib of [60, 64, 68, 100, 120, 126, 127, 128, 129, 136]) {
    await stage('image ' + mib + ' MiB'); await result('image ' + mib + ' MiB', await within(image(mib, 't' + mib), 25)); }
  await stage('done'); })();""",
    "syncxhr": """setTimeout(async () => { await stage('sync XHR of 200 MiB'); await sleep(500);
  const x = new XMLHttpRequest(); x.open('GET', '/big?mib=200&id=sync', false);
  let said; try { x.send(); said = 'returned, status ' + x.status + ', ' + (x.responseText.length / MIB) + ' MiB'; } catch (e) { said = 'threw: ' + e; }
  await result('sync XHR of 200 MiB', said); await stage('done'); }, 300);""",
    "repeat": """(async () => { for (let i = 0; i < 8; i++) { await stage('image ' + i + ' of 100 MiB loading');
    const said = await within(image(100, 'r' + i), 40); window.lastImage = null; await stage('after image ' + i + ': ' + said); await sleep(3000); }
  await stage('done'); })();""",
    "abort-nav": """stage('script of 1500 MiB loading'); const s = document.createElement('script'); s.src = '/big?mib=1500&rate=96&id=victim'; document.body.append(s);
  setTimeout(async () => { await stage('navigating away'); location.href = '/p/blank.html'; }, 5000);""",
    "abort-img": """stage('image of 1500 MiB loading'); const i = new Image(); i.src = '/big?mib=1500&rate=96&id=victim'; document.body.append(i);
  setTimeout(async () => { i.src = ''; i.remove(); await stage('image src cleared and element removed'); }, 5000);""",
    "abort-fetch": """stage('fetch of 1500 MiB, arrayBuffer() pending'); const c = new AbortController();
  fetch('/big?mib=1500&rate=96&id=victim', {signal: c.signal}).then(r => r.arrayBuffer()).catch(e => result('fetch', 'rejected: ' + e.name));
  setTimeout(async () => { c.abort(); await stage('aborted'); }, 5000);""",
    "abort-xhr": """stage('async XHR of 1500 MiB loading'); const x = new XMLHttpRequest(); x.responseType = 'arraybuffer';
  x.open('GET', '/big?mib=1500&rate=96&id=victim'); x.onabort = () => result('xhr', 'abort event'); x.send();
  setTimeout(async () => { x.abort(); await stage('aborted'); }, 5000);""",
    "kill": """stage('script of 1500 MiB loading'); const s = document.createElement('script'); s.src = '/big?mib=1500&rate=96&id=victim'; document.body.append(s);""",
    "conns": """(async () => { const n = %(n)d; let failed = 0; window.kept = [];
  for (let i = 0; i < n; i++) { window.kept.push(fetch('http://localhost:' + location.port + '/stall?i=' + i, {mode: 'no-cors'}).catch(() => { failed++; }));
    if (i %% 100 === 99) { await sleep(50); if (i %% 500 === 499) stage((i + 1) + ' fetches started, ' + failed + ' failed'); } }
  await sleep(4000); await result('fetches to a server that never answers', n + ' started, ' + failed + ' failed so far');
  await result('a small fetch afterwards', await within(fetch('/tiny').then(r => r.text()), 10)); await stage('done'); })();""",
    "flood": """(async () => { const n = %(n)d; let ok = 0, failed = 0; await stage(n + ' small fetches started at once'); await sleep(300);
  const all = []; for (let i = 0; i < n; i++) all.push(fetch('/tiny?i=' + i).then(r => r.text()).then(() => { ok++; }, () => { failed++; }));
  const said = await within(Promise.all(all).then(() => 'all settled'), 120);
  await result(n + ' small fetches at once', said + ': ' + ok + ' ok, ' + failed + ' failed'); await stage('done'); })();""",
    "streams": """(async () => { const n = %(n)d; window.kept = []; let heads = 0, failed = 0;
  for (let i = 0; i < n; i++) { window.kept.push(fetch('/big?mib=8&id=s' + i).then(r => { heads++; return r; }, () => { failed++; }));
    if (i %% 100 === 99) { await sleep(100); stage((i + 1) + ' unread fetches started, ' + heads + ' heads, ' + failed + ' failed'); } }
  await sleep(6000); await result('unread fetch responses', n + ' started, ' + heads + ' heads, ' + failed + ' failed'); await stage('done'); })();""",
    "blob": """(async () => { window.kept = [];
  for (let i = 0; i < 10; i++) { let said; try { window.kept.push(new Blob([new Uint8Array(100 * MIB)])); said = 'made'; } catch (e) { said = 'threw: ' + e; }
    await stage('blob ' + (i + 1) + ' of 100 MiB ' + said); await sleep(1500); }
  await result('10 blobs of 100 MiB', window.kept.length + ' made');
  await result('read the last one back', await within(window.kept[window.kept.length - 1].arrayBuffer().then(b => b.byteLength / MIB + ' MiB'), 20));
  await result('read the first one back', await within(window.kept[0].arrayBuffer().then(b => b.byteLength / MIB + ' MiB'), 20));
  const urls = window.kept.map(b => URL.createObjectURL(b));
  await result('fetch(blob: URL) of the first', await within(fetch(urls[0]).then(r => r.arrayBuffer()).then(b => b.byteLength / MIB + ' MiB'), 20));
  await stage('done'); })();""",
    "worker": """(async () => { const w = new Worker('/worker.js'); let last = 'started';
  w.onmessage = e => { last = e.data[0]; if (e.data.length > 1) result(e.data[0], e.data[1]); else stage('worker: ' + e.data[0]); };
  w.onerror = e => result('worker error event', e.message);
  for (let i = 0; i < 100; i++) { await sleep(1000); if (last === 'done') break; }
  await result('the worker\\'s last word', last); await stage('done'); })();""",
    "worker-endless": """stage('worker importScripts of 1500 MiB'); new Worker('/worker-endless.js');""",
    "worker-main": """stage('worker whose main script is 1500 MiB'); const w = new Worker('/big?mib=1500&rate=96&stall=1&id=victim'); w.onerror = () => result('worker', 'error event');""",
    "hash": """setTimeout(async () => { const mib = %(mib)d; await stage('location.hash of ' + mib + ' MiB'); await sleep(1000);
  let said; try { location.hash = 'a'.repeat(mib * MIB); said = location.hash.length / MIB + ' MiB read back'; } catch (e) { said = 'threw: ' + e; }
  window.R.hash = said; await sleep(6000); await stage('done'); }, 500);""",
    "storage-churn": """(async () => { const n = %(n)d; let said = n + ' writes, no error'; const value = 'a'.repeat(2 * MIB);
  for (let i = 0; i < n; i++) { try { localStorage.setItem('k', value + i); } catch (e) { said = 'write ' + i + ' threw ' + e.name; break; }
    if (i %% 25 === 24) { await stage((i + 1) + ' writes of 2 MiB to one localStorage key'); await sleep(200); } }
  await result('localStorage: one key rewritten with 2 MiB', said); await sleep(4000); await stage('done'); })();""",
    "history": """(async () => { const n = %(n)d; let said = n + ' entries pushed, no error'; const state = 'a'.repeat(8 * MIB);
  for (let i = 0; i < n; i++) { try { history.pushState(state + i, '', '?s=' + i); } catch (e) { said = 'push ' + i + ' threw ' + e.name; break; }
    if (i %% 10 === 9) { await stage((i + 1) + ' pushState entries of 8 MiB'); await sleep(300); } }
  await result('history.pushState with 8 MiB of state', said + '; history.length = ' + history.length); await sleep(4000); await stage('done'); })();""",
    "referrer": """(async () => { const kib = %(mib)d; await stage('URL made ' + kib + ' KiB long with pushState');
  history.pushState(null, '', '?q=' + 'a'.repeat(kib * 1024)); await sleep(500);
  window.R['after pushState'] = 'the page is still running';
  const said = await within(fetch('/tiny').then(r => r.text()), 10); window.R['a fetch from the long URL'] = said;
  await sleep(1000); window.R['one second later'] = 'the page is still running'; })();""",
    "bc": """(async () => { const n = %(n)d, mib = %(mib)d; let got = 0, errors = 0;
  addEventListener('message', e => { if (e.data === 'got') got++; if (e.data === 'messageerror') errors++; });
  for (let i = 0; i < n; i++) { const f = document.createElement('iframe'); f.src = '/p/bc-listener.html';
    await new Promise(r => { f.onload = r; document.body.append(f); }); }
  const bc = new BroadcastChannel('probe'); await stage('one message of ' + mib + ' MiB to ' + n + ' listeners in iframes'); await sleep(500);
  let said = 'posted'; try { bc.postMessage(new Uint8Array(mib * MIB)); } catch (e) { said = 'threw: ' + e; }
  for (let i = 0; i < 40 && got + errors < n; i++) await sleep(500);
  await result('BroadcastChannel: ' + mib + ' MiB to ' + n + ' listeners', said + '; ' + got + ' got it, ' + errors + ' messageerror');
  await stage('done'); })();""",
    "bc-listener": """const bc = new BroadcastChannel('probe'); bc.onmessage = () => parent.postMessage('got', '*'); bc.onmessageerror = () => parent.postMessage('messageerror', '*');""",
    "bc-worker": """(async () => { const n = %(n)d, mib = %(mib)d; let got = 0, ready = 0;
  const source = "const bc = new BroadcastChannel('probe'); bc.onmessage = () => postMessage('got'); bc.onmessageerror = () => postMessage('messageerror'); postMessage('ready');";
  const url = URL.createObjectURL(new Blob([source], {type: 'text/javascript'})); window.kept = [];
  for (let i = 0; i < n; i++) { const w = new Worker(url); w.onmessage = e => { if (e.data === 'ready') ready++; else got++; }; window.kept.push(w); }
  for (let i = 0; i < 40 && ready < n; i++) await sleep(250);
  const bc = new BroadcastChannel('probe'); await stage('10 messages of ' + mib + ' MiB to ' + ready + ' workers'); await sleep(500);
  let said = 'posted'; try { for (let i = 0; i < 10; i++) bc.postMessage(new Uint8Array(mib * MIB)); } catch (e) { said = 'threw: ' + e; }
  for (let i = 0; i < 60 && got < 10 * n; i++) await sleep(500);
  await result('BroadcastChannel: 10 x ' + mib + ' MiB to ' + n + ' workers', said + '; ' + got + ' of ' + 10 * n + ' deliveries arrived');
  await stage('done'); })();""",
    "bc-many": """const n = %(n)d; let got = 0; window.kept = [];
  for (let i = 0; i < n; i++) { const bc = new BroadcastChannel('probe');
    bc.onmessage = e => { got++; report('listener tab: deliveries', got + ' of ' + n + ', ' + (e.data.byteLength / MIB) + ' MiB each'); };
    bc.onmessageerror = () => report('listener tab: messageerror', 'fired'); window.kept.push(bc); }
  report('listener tab', n + ' channels listening');""",
    "bc-cross": """(async () => { const mib = %(mib)d; await sleep(4000); const bc = new BroadcastChannel('probe');
  await stage('one message of ' + mib + ' MiB posted to the other tab'); await sleep(300);
  let said = 'posted'; try { bc.postMessage(new Uint8Array(mib * MIB)); } catch (e) { said = 'threw: ' + e; }
  await result('sender tab', said); await sleep(12000); await result('sender tab afterwards', 'still running'); await stage('done'); })();""",
    "mp": """(async () => { const n = %(n)d, mib = %(mib)d; let acks = 0, errs = 0, threw = '';
  const f = document.createElement('iframe'); f.src = 'http://localhost:' + location.port + '/p/mp-peer.html';
  await new Promise(r => { f.onload = r; document.body.append(f); }); await sleep(500);
  const open = mode => { const ch = new MessageChannel(); ch.port1.onmessage = e => { acks++; }; ch.port1.onmessageerror = () => { errs++; };
    return [ch, () => f.contentWindow.postMessage(mode, '*', [ch.port2])]; };
  const send = (port, count) => { try { for (let i = 0; i < count; i++) port.postMessage(new Uint8Array(mib * MIB)); } catch (e) { threw = ' threw: ' + e; } };
  const settle = async (want, s) => { for (let i = 0; i < s * 2 && acks + errs < want; i++) await sleep(500); return acks + ' of ' + want + ' acknowledged, ' + errs + ' messageerror on the sender' + threw; };
  const [ch, give] = open('start'); give(); await sleep(1500); await stage(n + ' port messages of ' + mib + ' MiB to another renderer'); await sleep(300);
  send(ch.port1, n); await result('MessagePort: ' + n + ' x ' + mib + ' MiB', await settle(n, 40));
  await result('a small fetch afterwards', await within(fetch('/tiny').then(r => r.text()), 10)); await stage('done'); })();""",
    "mp-busy": """(async () => { const n = %(n)d, mib = %(mib)d; let acks = 0, errs = 0, threw = '';
  const f = document.createElement('iframe'); f.src = 'http://localhost:' + location.port + '/p/mp-peer.html';
  await new Promise(r => { f.onload = r; document.body.append(f); }); await sleep(500);
  const open = mode => { const ch = new MessageChannel(); ch.port1.onmessage = e => { acks++; }; ch.port1.onmessageerror = () => { errs++; };
    return [ch, () => f.contentWindow.postMessage(mode, '*', [ch.port2])]; };
  const send = (port, count) => { try { for (let i = 0; i < count; i++) port.postMessage(new Uint8Array(mib * MIB)); } catch (e) { threw = ' threw: ' + e; } };
  const settle = async (want, s) => { for (let i = 0; i < s * 2 && acks + errs < want; i++) await sleep(500); return acks + ' of ' + want + ' acknowledged, ' + errs + ' messageerror on the sender' + threw; };
  const [ch, give] = open('busy'); give(); await sleep(1500); await stage(n + ' x ' + mib + ' MiB while the receiver is busy for 10 s'); await sleep(300);
  send(ch.port1, n); await result('MessagePort, receiver busy: ' + n + ' x ' + mib + ' MiB', await settle(n, 50));
  await result('a small fetch afterwards', await within(fetch('/tiny').then(r => r.text()), 10)); await stage('done'); })();""",
    "mp-queued": """(async () => { const n = %(n)d, mib = %(mib)d; let acks = 0, errs = 0, threw = '';
  const f = document.createElement('iframe'); f.src = 'http://localhost:' + location.port + '/p/mp-peer.html';
  await new Promise(r => { f.onload = r; document.body.append(f); }); await sleep(500);
  const open = mode => { const ch = new MessageChannel(); ch.port1.onmessage = e => { acks++; }; ch.port1.onmessageerror = () => { errs++; };
    return [ch, () => f.contentWindow.postMessage(mode, '*', [ch.port2])]; };
  const send = (port, count) => { try { for (let i = 0; i < count; i++) port.postMessage(new Uint8Array(mib * MIB)); } catch (e) { threw = ' threw: ' + e; } };
  const settle = async (want, s) => { for (let i = 0; i < s * 2 && acks + errs < want; i++) await sleep(500); return acks + ' of ' + want + ' acknowledged, ' + errs + ' messageerror on the sender' + threw; };
  const [ch, give] = open('start'); await stage(n + ' x ' + mib + ' MiB posted before the port is transferred'); await sleep(300);
  send(ch.port1, n); await sleep(500); give(); await result('MessagePort, queued then transferred: ' + n + ' x ' + mib + ' MiB', await settle(n, 50));
  await result('a small fetch afterwards', await within(fetch('/tiny').then(r => r.text()), 10)); await stage('done'); })();""",
    "mp-never": """(async () => { const n = %(n)d, mib = %(mib)d; let acks = 0, errs = 0, threw = '';
  const f = document.createElement('iframe'); f.src = 'http://localhost:' + location.port + '/p/mp-peer.html';
  await new Promise(r => { f.onload = r; document.body.append(f); }); await sleep(500);
  const open = mode => { const ch = new MessageChannel(); ch.port1.onmessage = e => { acks++; }; ch.port1.onmessageerror = () => { errs++; };
    return [ch, () => f.contentWindow.postMessage(mode, '*', [ch.port2])]; };
  const send = (port, count) => { try { for (let i = 0; i < count; i++) port.postMessage(new Uint8Array(mib * MIB)); } catch (e) { threw = ' threw: ' + e; } };
  const settle = async (want, s) => { for (let i = 0; i < s * 2 && acks + errs < want; i++) await sleep(500); return acks + ' of ' + want + ' acknowledged, ' + errs + ' messageerror on the sender' + threw; };
  const ports = %(ports)d; window.kept = []; for (let i = 0; i < ports; i++) { const [ch, give] = open('never'); give(); window.kept.push(ch); } await sleep(1500);
  await stage(ports + ' ports the receiver never starts, ' + n + ' x ' + mib + ' MiB to each'); await sleep(300);
  for (const ch of window.kept) send(ch.port1, n); await sleep(12000);
  await result('MessagePort, never started: ' + ports + ' ports, ' + n + ' x ' + mib + ' MiB each', 'posted;' + (threw || ' nothing thrown') + '; ' + errs + ' messageerror on the sender');
  await result('a small fetch afterwards', await within(fetch('/tiny').then(r => r.text()), 10)); await stage('done'); })();""",
    "mp-peer": """let got = 0, bytes = 0, errors = 0, held = [];
addEventListener('message', e => { if (!e.ports.length) return; const port = e.ports[0], mode = e.data; held.push(port);
  if (mode === 'never') { report('peer', 'holds ' + held.length + ' ports it never starts'); return; }
  port.onmessage = m => { got++; bytes += m.data.byteLength || 0; report('peer: deliveries', got + ', ' + (bytes / MIB) + ' MiB in all'); port.postMessage(got); };
  port.onmessageerror = () => { errors++; report('peer: messageerror', errors); port.postMessage('e'); };
  if (mode === 'busy') setTimeout(() => { const until = Date.now() + 10000; while (Date.now() < until) {} report('peer', 'the busy loop of 10 s is over'); }, 1700);
  report('peer', 'port started, mode ' + mode); });
report('peer loaded', 'yes');""",
    "pm": """(async () => { const n = %(n)d, mib = %(mib)d; let acks = 0, errs = 0, threw = '';
  addEventListener('message', e => { if (e.data === 'got') acks++; if (e.data === 'messageerror') errs++; });
  const f = document.createElement('iframe'); f.src = 'http://localhost:' + location.port + '/p/x-peer.html';
  await new Promise(r => { f.onload = r; document.body.append(f); }); await sleep(500);
  const settle = async (want, s) => { for (let i = 0; i < s * 2 && acks + errs < want; i++) await sleep(500); return acks + ' of ' + want + ' acknowledged, ' + errs + ' messageerror' + threw; };
  await stage(n + ' window.postMessage of ' + mib + ' MiB to a cross-site iframe'); await sleep(300);
  try { for (let i = 0; i < n; i++) f.contentWindow.postMessage(new Uint8Array(mib * MIB), '*'); } catch (e) { threw = ' threw: ' + e; }
  await result('window.postMessage: ' + n + ' x ' + mib + ' MiB', await settle(n, 40)); await result('a small fetch afterwards', await within(fetch('/tiny').then(r => r.text()), 10)); await stage('done'); })();""",
    "pm-busy": """(async () => { const n = %(n)d, mib = %(mib)d; let acks = 0, errs = 0, threw = '';
  addEventListener('message', e => { if (e.data === 'got') acks++; if (e.data === 'messageerror') errs++; });
  const f = document.createElement('iframe'); f.src = 'http://localhost:' + location.port + '/p/x-peer.html';
  await new Promise(r => { f.onload = r; document.body.append(f); }); await sleep(500);
  const settle = async (want, s) => { for (let i = 0; i < s * 2 && acks + errs < want; i++) await sleep(500); return acks + ' of ' + want + ' acknowledged, ' + errs + ' messageerror' + threw; };
  f.contentWindow.postMessage('busy', '*'); await sleep(1000);
  await stage(n + ' window.postMessage of ' + mib + ' MiB while the iframe is busy for 10 s'); await sleep(300);
  try { for (let i = 0; i < n; i++) f.contentWindow.postMessage(new Uint8Array(mib * MIB), '*'); } catch (e) { threw = ' threw: ' + e; }
  await result('window.postMessage, receiver busy: ' + n + ' x ' + mib + ' MiB', await settle(n, 50)); await result('a small fetch afterwards', await within(fetch('/tiny').then(r => r.text()), 10)); await stage('done'); })();""",
    "stream": """(async () => { const n = %(n)d, mib = %(mib)d; let acks = 0, errs = 0, threw = '';
  addEventListener('message', e => { if (e.data === 'got') acks++; if (e.data === 'messageerror') errs++; });
  const f = document.createElement('iframe'); f.src = 'http://localhost:' + location.port + '/p/x-peer.html';
  await new Promise(r => { f.onload = r; document.body.append(f); }); await sleep(500);
  const settle = async (want, s) => { for (let i = 0; i < s * 2 && acks + errs < want; i++) await sleep(500); return acks + ' of ' + want + ' acknowledged, ' + errs + ' messageerror' + threw; };
  let ctl; const rs = new ReadableStream({start(c) { ctl = c; }}); let said = 'transferred';
  try { f.contentWindow.postMessage({mode: '%(mode)s', stream: rs}, '*', [rs]); } catch (e) { said = 'transfer threw: ' + e; }
  await sleep(1000); await stage(n + ' chunks of ' + mib + ' MiB into a stream transferred to a cross-site iframe (%(mode)s)'); await sleep(300);
  try { for (let i = 0; i < n; i++) ctl.enqueue(new Uint8Array(mib * MIB)); ctl.close(); } catch (e) { threw = ' threw: ' + e; }
  await result('transferred stream (%(mode)s): ' + n + ' x ' + mib + ' MiB', said + '; ' + await settle(1, '%(mode)s' === 'read' ? 50 : 12)); await result('a small fetch afterwards', await within(fetch('/tiny').then(r => r.text()), 10)); await stage('done'); })();""",
    "sw": """(async () => { const n = %(n)d, mib = %(mib)d; let acks = 0, errs = 0, threw = '';
  const w = new SharedWorker('/sw.js'); w.port.onmessage = () => { acks++; }; w.port.onmessageerror = () => { errs++; }; w.onerror = () => report('shared worker', 'error event'); await sleep(2500);
  w.port.postMessage('hello'); await sleep(1000); const ready = acks; acks = 0;
  await stage(n + ' messages of ' + mib + ' MiB to a shared worker'); await sleep(300);
  try { for (let i = 0; i < n; i++) w.port.postMessage(new Uint8Array(mib * MIB)); } catch (e) { threw = ' threw: ' + e; }
  for (let i = 0; i < 80 && acks + errs < n; i++) await sleep(500);
  await result('SharedWorker: ' + n + ' x ' + mib + ' MiB', 'worker answered a small message first: ' + (ready > 0) + '; ' + acks + ' of ' + n + ' acknowledged, ' + errs + ' messageerror' + threw); await result('a small fetch afterwards', await within(fetch('/tiny').then(r => r.text()), 10)); await stage('done'); })();""",
    "st-writer": """(async () => { const n = %(n)d, mib = %(mib)d; await sleep(4000); const big = 'a'.repeat(mib * MIB); let threw = '';
  await stage(n + ' localStorage writes of ' + mib + ' M chars, another tab listens for storage events'); await sleep(300);
  try { for (let i = 0; i < n; i++) localStorage.setItem('k', big + i); } catch (e) { threw = ' threw: ' + e; }
  await result('writer tab', n + ' writes done' + threw); await sleep(15000); await result('writer tab afterwards', 'still running'); await result('a small fetch afterwards', await within(fetch('/tiny').then(r => r.text()), 10)); await stage('done'); })();""",
    "st-listener": """let got = 0, chars = 0; addEventListener('storage', e => { got++; chars += (e.newValue || '').length + (e.oldValue || '').length;
    if (got %% 10 === 1 || got >= %(n)d) report('listener tab: storage events', got + ', ' + Math.round(chars / MIB) + ' M chars in all'); });
  if (%(ports)d > 1) setTimeout(() => { const until = Date.now() + 10000; while (Date.now() < until) {} report('listener tab', 'the busy loop of 10 s is over'); }, 4200);
  report('listener tab', 'listening');""",
    "x-peer": """let got = 0, bytes = 0;
addEventListener('message', async e => {
  if (e.data === 'busy') { setTimeout(() => { const until = Date.now() + 10000; while (Date.now() < until) {} report('peer', 'the busy loop of 10 s is over'); }, 1200); return; }
  if (e.data && e.data.mode) { const stream = e.data.stream; window.held = stream; report('peer: stream arrived', e.data.mode + ', a ReadableStream: ' + (stream instanceof ReadableStream));
    if (e.data.mode !== 'read') return; const reader = stream.getReader(); let total = 0;
    for (;;) { const {done, value} = await reader.read(); if (done) break; total += value.byteLength; report('peer: stream bytes', (total / MIB) + ' MiB'); }
    report('peer: stream', 'read to the end, ' + (total / MIB) + ' MiB'); parent.postMessage('got', '*'); return; }
  if (e.data instanceof ReadableStream) return;
  got++; bytes += e.data.byteLength || 0; report('peer: deliveries', got + ', ' + (bytes / MIB) + ' MiB in all'); parent.postMessage('got', '*'); });
addEventListener('messageerror', () => { report('peer: messageerror', 'fired'); parent.postMessage('messageerror', '*'); });
report('peer loaded', 'yes');""",
    "viz-passes": """(async () => { const frames = n => new Promise(r => { let k = 0; const step = () => (++k >= n ? r() : requestAnimationFrame(step)); requestAnimationFrame(step); }); const n = %(n)d; await stage('n elements that each need their own render pass (filter + opacity)'); await sleep(300);
  for (let i = 0; i < n; i++) { const d = document.createElement('div'); d.style.cssText = 'position:absolute;width:6px;height:6px;background:rgb(' + (i %% 255) + ',80,160);filter:blur(1px);opacity:.9;left:' + (i %% 150) * 7 + 'px;top:' + Math.floor(i / 150) * 7 + 'px'; document.body.append(d); } await within(frames(5), 20); await sleep(4000); await result('n elements that each need their own render pass (filter + opacity)', 'the page is still running; 5 animation frames ran: ' + (await within(frames(5).then(() => 'yes'), 10)));
  await result('a small fetch afterwards', await within(fetch('/tiny').then(r => r.text()), 10)); await stage('done'); })();""",
    "viz-filters": """(async () => { const frames = n => new Promise(r => { let k = 0; const step = () => (++k >= n ? r() : requestAnimationFrame(step)); requestAnimationFrame(step); }); const n = %(n)d; await stage('one element with n filter functions'); await sleep(300);
  const d = document.createElement('div'); d.style.cssText = 'width:200px;height:200px;background:teal;filter:' + Array(n).fill('brightness(1.01)').join(' '); document.body.append(d); await within(frames(5), 20); await sleep(4000); await result('one element with n filter functions', 'the page is still running; 5 animation frames ran: ' + (await within(frames(5).then(() => 'yes'), 10)));
  await result('a small fetch afterwards', await within(fetch('/tiny').then(r => r.text()), 10)); await stage('done'); })();""",
    "viz-canvas": """(async () => { const frames = n => new Promise(r => { let k = 0; const step = () => (++k >= n ? r() : requestAnimationFrame(step)); requestAnimationFrame(step); }); const n = %(n)d; await stage('a canvas n pixels on each side'); await sleep(300);
  const c = document.createElement('canvas'); c.width = n; c.height = n; document.body.append(c); const g = c.getContext('2d'); let said = 'context: ' + (g ? 'yes' : 'null'); if (g) { g.fillStyle = 'teal'; g.fillRect(0, 0, n, n); } report('canvas', said + '; size ' + c.width + 'x' + c.height); await within(frames(5), 20); await sleep(4000); await result('a canvas n pixels on each side', 'the page is still running; 5 animation frames ran: ' + (await within(frames(5).then(() => 'yes'), 10)));
  await result('a small fetch afterwards', await within(fetch('/tiny').then(r => r.text()), 10)); await stage('done'); })();""",
    "viz-layers": """(async () => { const frames = n => new Promise(r => { let k = 0; const step = () => (++k >= n ? r() : requestAnimationFrame(step)); requestAnimationFrame(step); }); const n = %(n)d; await stage('n composited layers (will-change: transform)'); await sleep(300);
  for (let i = 0; i < n; i++) { const d = document.createElement('div'); d.style.cssText = 'position:absolute;width:8px;height:8px;will-change:transform;background:rgb(' + (i %% 255) + ',160,80);left:' + (i %% 120) * 9 + 'px;top:' + Math.floor(i / 120) * 9 + 'px'; document.body.append(d); } await within(frames(5), 20); await sleep(4000); await result('n composited layers (will-change: transform)', 'the page is still running; 5 animation frames ran: ' + (await within(frames(5).then(() => 'yes'), 10)));
  await result('a small fetch afterwards', await within(fetch('/tiny').then(r => r.text()), 10)); await stage('done'); })();""",
    "viz-big": """(async () => { const frames = n => new Promise(r => { let k = 0; const step = () => (++k >= n ? r() : requestAnimationFrame(step)); requestAnimationFrame(step); }); const n = %(n)d; await stage('one composited layer n pixels on each side'); await sleep(300);
  const d = document.createElement('div'); d.style.cssText = 'width:' + n + 'px;height:' + n + 'px;will-change:transform;background:linear-gradient(135deg,teal,orange)'; document.body.append(d); await frames(3); scrollTo(n / 2, n / 2); await frames(3); scrollTo(n - 2000, n - 2000); await within(frames(5), 20); await sleep(4000); await result('one composited layer n pixels on each side', 'the page is still running; 5 animation frames ran: ' + (await within(frames(5).then(() => 'yes'), 10)));
  await result('a small fetch afterwards', await within(fetch('/tiny').then(r => r.text()), 10)); await stage('done'); })();""",
    "viz-frames": """(async () => { const frames = n => new Promise(r => { let k = 0; const step = () => (++k >= n ? r() : requestAnimationFrame(step)); requestAnimationFrame(step); }); const n = %(n)d; await stage('n small iframes'); await sleep(300);
  for (let i = 0; i < n; i++) { const f = document.createElement('iframe'); f.srcdoc = '<body style=background:teal>'; f.style.cssText = 'width:6px;height:6px;border:0;position:absolute;left:' + (i %% 150) * 7 + 'px;top:' + Math.floor(i / 150) * 7 + 'px'; document.body.append(f); } await sleep(3000); await within(frames(5), 20); await sleep(4000); await result('n small iframes', 'the page is still running; 5 animation frames ran: ' + (await within(frames(5).then(() => 'yes'), 10)));
  await result('a small fetch afterwards', await within(fetch('/tiny').then(r => r.text()), 10)); await stage('done'); })();""",
    "viz-scrollers": """(async () => { const frames = n => new Promise(r => { let k = 0; const step = () => (++k >= n ? r() : requestAnimationFrame(step)); requestAnimationFrame(step); }); const n = %(n)d; await stage('n small scrollers'); await sleep(300);
  for (let i = 0; i < n; i++) { const d = document.createElement('div'); d.style.cssText = 'position:absolute;width:8px;height:8px;overflow:scroll;left:' + (i %% 120) * 9 + 'px;top:' + Math.floor(i / 120) * 9 + 'px'; d.innerHTML = '<div style=height:40px;background:teal></div>'; document.body.append(d); } await within(frames(5), 20); await sleep(4000); await result('n small scrollers', 'the page is still running; 5 animation frames ran: ' + (await within(frames(5).then(() => 'yes'), 10)));
  await result('a small fetch afterwards', await within(fetch('/tiny').then(r => r.text()), 10)); await stage('done'); })();""",
    "viz-images": """(async () => { const frames = n => new Promise(r => { let k = 0; const step = () => (++k >= n ? r() : requestAnimationFrame(step)); requestAnimationFrame(step); }); const n = %(n)d; await stage('n canvases of 2048x2048 drawn every frame'); await sleep(300);
  const all = []; for (let i = 0; i < n; i++) { const c = document.createElement('canvas'); c.width = c.height = 2048; c.style.cssText = 'width:40px;height:40px'; document.body.append(c); all.push(c.getContext('2d')); } for (let k = 0; k < 30; k++) { for (const g of all) { g.fillStyle = 'rgb(' + (k * 8) + ',99,99)'; g.fillRect(0, 0, 2048, 2048); } await frames(1); } await within(frames(5), 20); await sleep(4000); await result('n canvases of 2048x2048 drawn every frame', 'the page is still running; 5 animation frames ran: ' + (await within(frames(5).then(() => 'yes'), 10)));
  await result('a small fetch afterwards', await within(fetch('/tiny').then(r => r.text()), 10)); await stage('done'); })();""",
    "viz-backdrop": """(async () => { const frames = n => new Promise(r => { let k = 0; const step = () => (++k >= n ? r() : requestAnimationFrame(step)); requestAnimationFrame(step); }); const n = %(n)d; await stage('n small elements with backdrop-filter'); await sleep(300);
  document.body.style.background = 'linear-gradient(teal,orange)'; for (let i = 0; i < n; i++) { const d = document.createElement('div'); d.style.cssText = 'float:left;width:12px;height:12px;background:#0001;backdrop-filter:blur(1px)'; document.body.append(d); } await within(frames(5), 20); await sleep(4000); await result('n small elements with backdrop-filter', 'the page is still running; 5 animation frames ran: ' + (await within(frames(5).then(() => 'yes'), 10)));
  await result('a small fetch afterwards', await within(fetch('/tiny').then(r => r.text()), 10)); await stage('done'); })();""",
    "viz-canvas-filter": """(async () => { const frames = n => new Promise(r => { let k = 0; const step = () => (++k >= n ? r() : requestAnimationFrame(step)); requestAnimationFrame(step); }); const n = %(n)d; await stage('n small drawn canvases with a filter'); await sleep(300);
  for (let i = 0; i < n; i++) { const c = document.createElement('canvas'); c.width = c.height = 12; c.style.cssText = 'float:left;filter:blur(1px)'; document.body.append(c); const g = c.getContext('2d'); g.fillStyle = 'teal'; g.fillRect(0, 0, 12, 12); } await within(frames(5), 20); await sleep(4000); await result('n small drawn canvases with a filter', 'the page is still running; 5 animation frames ran: ' + (await within(frames(5).then(() => 'yes'), 10)));
  await result('a small fetch afterwards', await within(fetch('/tiny').then(r => r.text()), 10)); await stage('done'); })();""",
    "viz-canvas-grow": """(async () => { const frames = n => new Promise(r => { let k = 0; const step = () => (++k >= n ? r() : requestAnimationFrame(step)); requestAnimationFrame(step); }); const n = %(n)d; await stage('a drawn canvas whose width is then set to n'); await sleep(300);
  const c = document.createElement('canvas'); c.width = c.height = 100; c.style.cssText = 'width:200px;height:200px'; document.body.append(c); let g = c.getContext('2d'); g.fillStyle = 'teal'; g.fillRect(0, 0, 100, 100); await frames(3); c.width = n; g = c.getContext('2d'); g.fillStyle = 'orange'; g.fillRect(0, 0, n, 100); await within(frames(5), 20); await sleep(4000); await result('a drawn canvas whose width is then set to n', 'the page is still running; 5 animation frames ran: ' + (await within(frames(5).then(() => 'yes'), 10)));
  await result('a small fetch afterwards', await within(fetch('/tiny').then(r => r.text()), 10)); await stage('done'); })();""",
    "viz-nan": """(async () => { const frames = n => new Promise(r => { let k = 0; const step = () => (++k >= n ? r() : requestAnimationFrame(step)); requestAnimationFrame(step); }); const n = %(n)d; await stage('a drop-shadow whose blur is NaN'); await sleep(300);
  const d = document.createElement('div'); d.style.cssText = 'width:200px;height:200px;background:teal;backdrop-filter:drop-shadow(0 0 calc(NaN * 1px) red);filter:drop-shadow(0 0 calc(NaN * 1px) red)'; document.body.append(d); report('computed filter', getComputedStyle(d).filter + ' | ' + getComputedStyle(d).backdropFilter); await within(frames(5), 20); await sleep(4000); await result('a drop-shadow whose blur is NaN', 'the page is still running; 5 animation frames ran: ' + (await within(frames(5).then(() => 'yes'), 10)));
  await result('a small fetch afterwards', await within(fetch('/tiny').then(r => r.text()), 10)); await stage('done'); })();""",
    "x-title": """(async () => { const n = %(n)d, mib = %(mib)d; await stage(n + ' titles of ' + mib + ' M chars in a row'); await sleep(300);
  const big = 'a'.repeat(mib * MIB); for (let i = 0; i < n; i++) document.title = big + i; await result('document.title', 'set ' + n + ' times'); await sleep(3000); await result('afterwards', 'the page is still running');
  await result('a small fetch afterwards', await within(fetch('/tiny').then(r => r.text()), 10)); await stage('done'); })();""",
    "x-cookie": """(async () => { const n = %(n)d, mib = %(mib)d; await stage(n + ' cookie assignments of ' + mib + ' M chars in a row'); await sleep(300);
  const big = 'a'.repeat(mib * MIB); let threw = ''; try { for (let i = 0; i < n; i++) document.cookie = 'k' + i + '=' + big; } catch (e) { threw = ' threw: ' + e; } await result('document.cookie', 'assigned ' + n + ' times' + threw); await sleep(3000); await result('afterwards', 'the page is still running');
  await result('a small fetch afterwards', await within(fetch('/tiny').then(r => r.text()), 10)); await stage('done'); })();""",
    "x-framename": """(async () => { const mib = %(mib)d; await stage('an iframe whose name is ' + mib + ' M chars, then its srcdoc changes'); await sleep(300);
  const f = document.createElement('iframe'); f.name = 'a'.repeat(mib * MIB); f.srcdoc = '<body>one'; document.body.append(f); await sleep(1500);
  await result('iframe with a huge name', 'appended'); f.srcdoc = '<body>two'; await sleep(1500); await result('its srcdoc changed', 'done'); await sleep(3000); await result('afterwards', 'the page is still running');
  await result('a small fetch afterwards', await within(fetch('/tiny').then(r => r.text()), 10)); await stage('done'); })();""",
    "x-form": """(async () => { const n = %(n)d; await stage('a multipart form with ' + n + ' file parts'); await sleep(300);
  const fd = new FormData(); for (let i = 0; i < n; i++) fd.append('f' + i, new Blob(['x' + i]), 'f' + i + '.txt');
  await result('fetch with FormData of ' + n + ' files', await within(fetch('/sink?form', {method: 'POST', body: fd}).then(r => r.text()).then(t => 'server got ' + t), 15));
  const form = document.createElement('form'); form.method = 'POST'; form.enctype = 'multipart/form-data'; form.action = '/sink?nav'; form.target = 'sinkframe';
  const fr = document.createElement('iframe'); fr.name = 'sinkframe'; document.body.append(fr, form);
  const dt = new DataTransfer(); let said = 'no DataTransfer files'; try { for (let i = 0; i < n; i++) dt.items.add(new File(['x'], 'f' + i + '.txt')); const inp = document.createElement('input'); inp.type = 'file'; inp.name = 'f'; inp.multiple = true; inp.files = dt.files; form.append(inp); form.submit(); said = 'submitted'; } catch (e) { said = 'threw: ' + e; }
  await result('form submission with ' + n + ' files', said); await sleep(3000); await result('afterwards', 'the page is still running');
  await result('a small fetch afterwards', await within(fetch('/tiny').then(r => r.text()), 10)); await stage('done'); })();""",
    "x-ws": """(async () => { const n = %(n)d; await stage(n + ' WebSockets created and closed in one task'); await sleep(300);
  let threw = ''; try { for (let i = 0; i < n; i++) { const w = new WebSocket('ws://localhost:' + location.port + '/ws' + i); w.close(); } } catch (e) { threw = ' threw: ' + e; }
  await result('WebSockets created and closed', n + threw); await sleep(3000); await result('afterwards', 'the page is still running');
  await result('a small fetch afterwards', await within(fetch('/tiny').then(r => r.text()), 10)); await stage('done'); })();""",
    "x-hist": """(async () => { await stage('an entry with history.state, then its URL starts redirecting to another site, then history.back()');
  history.replaceState({secret: 'state written by ' + location.origin}, ''); window.name = 'name written by ' + location.origin;
  await fetch('/flip'); await sleep(200); location.href = '/p/x-hist-mid.html'; })();""",
    "x-hist-mid": """(async () => { await sleep(300); history.back(); })();""",
    "x-hist-b": """(async () => { await result('document that committed', location.href.slice(0, 60));
  await result('history.state seen by the other site', JSON.stringify(history.state));
  await result('window.name seen by the other site', JSON.stringify(window.name));
  await result('history.length', history.length); await stage('done'); })();""",
    "x-idbtx": body_idb + """(async () => { await stage('two sites each run 40 IndexedDB transactions of 100 ms at the same time');
  const f = document.createElement('iframe'); f.src = 'http://localhost:' + location.port + '/p/x-idbtx-peer.html'; document.body.append(f);
  await sleep(%(n)d); await idbrun('main page'); await sleep(1500); await stage('done'); })();""",
    "x-idbtx-peer": body_idb + """(async () => { await idbrun('cross-site iframe'); })();""",
    "c-peer": """const other = location.hostname === 'localhost' ? '127.0.0.1' : 'localhost'; const rnd = n => Math.floor(Math.random() * n);
addEventListener('message', e => { try { e.source && e.source.postMessage('echo', '*'); } catch (x) {} if (e.ports && e.ports[0]) { const p = e.ports[0]; p.onmessage = m => { try { p.postMessage(m.data); } catch (x) {} }; if (rnd(3) === 0) p.close(); } });
try { const bc = new BroadcastChannel('churn'); bc.onmessage = () => {}; setTimeout(() => { try { bc.postMessage('from peer'); if (rnd(2)) bc.close(); } catch (x) {} }, rnd(20)); } catch (x) {}
try { parent.postMessage('hello', '*'); } catch (x) {}
const hop = +(new URLSearchParams(location.search).get('hop') || 0);
if (hop < 3 && rnd(2) === 0) setTimeout(() => { const to = rnd(2) ? other : location.hostname; const u = 'http://' + to + ':' + location.port + '/p/c-peer.html?hop=' + (hop + 1);
  const how = rnd(4); if (how === 0) location.href = u; else if (how === 1) location.replace(u); else if (how === 2) { history.pushState({a: 1}, '', '?hop=' + hop + '&s'); history.back(); } else { window.name = 'n' + rnd(1000); location.hash = 'h' + rnd(9); } }, rnd(25));""",
    "c-frames": """(async () => { const secs = %(n)d; await stage('frame churn for ' + secs + ' s: cross-site iframes created, navigated, renamed, messaged and removed at random');
  const rnd = n => Math.floor(Math.random() * n); const hosts = ['localhost', '127.0.0.1']; let made = 0, echoes = 0; addEventListener('message', () => { echoes++; });
  const bc = new BroadcastChannel('churn'); bc.onmessage = () => {}; const until = performance.now() + secs * 1000; const live = [];
  const src = () => 'http://' + hosts[rnd(2)] + ':' + location.port + '/p/c-peer.html';
  const allowed = '%(mode)s'; while (performance.now() < until) { let act = rnd(10); if (allowed !== 'read' && act >= 4 && !allowed.includes(String(act))) act = 9;
    if (act < 4 || live.length < 3) { const f = document.createElement('iframe'); f.name = 'f' + made; f.src = src(); (live.length && rnd(3) === 0 ? document.body : document.body).append(f); live.push(f); made++; }
    else { const i = rnd(live.length), f = live[i];
      if (act === 4) { f.src = src(); } else if (act === 5) { f.name = 'renamed' + rnd(100); try { f.contentWindow.postMessage('ping', '*'); } catch (x) {} }
      else if (act === 6) { const ch = new MessageChannel(); ch.port1.onmessage = () => {}; try { ch.port1.postMessage('queued before transfer'); f.contentWindow.postMessage('port', '*', [ch.port2]); ch.port1.postMessage('after'); } catch (x) {} if (rnd(2)) { f.remove(); live.splice(i, 1); } }
      else if (act === 7) { try { f.contentWindow.focus(); f.contentWindow.location.replace(src()); } catch (x) {} bc.postMessage('from main'); }
      else if (act === 8) { f.srcdoc = '<p>srcdoc ' + made + '</p>'; }
      else { f.remove(); live.splice(i, 1); } }
    if (live.length > 12) { live.shift().remove(); }
    if (rnd(4) === 0) await sleep(rnd(12)); else if (rnd(3) === 0) await new Promise(r => setTimeout(r, 0)); }
  await result('iframes made / echoes received', made + ' / ' + echoes); await sleep(1500);
  const alive = await within(new Promise(done => { const f = document.createElement('iframe'); addEventListener('message', function once(e) { if (e.data === 'hello') { removeEventListener('message', once); done('a new cross-site iframe still loads and answers'); } }); f.src = 'http://localhost:' + location.port + '/p/c-peer.html?hop=9'; document.body.append(f); }), 10);
  await result('afterwards', alive); await stage('done'); })();""",
    "c-objects": """(async () => { const secs = %(n)d; await stage('object churn for ' + secs + ' s: workers, shared workers, fetches, WebSockets, IndexedDB and ports created and ended at random');
  const rnd = n => Math.floor(Math.random() * n); let n = 0; const until = performance.now() + secs * 1000; const f = document.createElement('iframe'); f.src = 'http://localhost:' + location.port + '/p/c-objects-peer.html'; document.body.append(f);
  const churn = async () => { while (performance.now() < until) { n++; const act = rnd(8);
    try {
      if (act === 0) { const w = new Worker('/worker.js'); w.onmessage = () => {}; setTimeout(() => w.terminate(), rnd(15)); }
      else if (act === 1) { const w = new SharedWorker('/sw.js'); w.port.onmessage = () => {}; w.port.postMessage(new Uint8Array(1024)); setTimeout(() => w.port.close(), rnd(15)); }
      else if (act === 2) { const c = new AbortController(); fetch('/big?mib=4&id=c' + n, {signal: c.signal}).then(r => rnd(2) ? r.arrayBuffer() : r.body.cancel()).catch(() => {}); setTimeout(() => c.abort(), rnd(20)); }
      else if (act === 3) { const x = new XMLHttpRequest(); x.open('GET', '/tiny?c' + n); x.send(); setTimeout(() => x.abort(), rnd(5)); }
      else if (act === 4) { const u = URL.createObjectURL(new Blob([new Uint8Array(65536)])); fetch(u).then(r => r.arrayBuffer()).catch(() => {}); if (rnd(2)) URL.revokeObjectURL(u); else setTimeout(() => URL.revokeObjectURL(u), rnd(5)); }
      else if (act === 5) { const r = indexedDB.open('churn' + rnd(3), rnd(2) + 1); r.onupgradeneeded = () => { try { r.result.createObjectStore('s' + n); } catch (x) {} }; r.onsuccess = () => { const db = r.result; db.onversionchange = () => db.close(); try { const tx = db.transaction(db.objectStoreNames[0], 'readwrite'); tx.objectStore(db.objectStoreNames[0]).put(n, 'k'); if (rnd(3) === 0) tx.abort(); } catch (x) {} setTimeout(() => db.close(), rnd(10)); }; r.onerror = e => e.preventDefault(); r.onblocked = () => {}; }
      else if (act === 6) { const ch = new MessageChannel(); ch.port1.postMessage('a'); f.contentWindow.postMessage('port', '*', [ch.port2]); ch.port1.postMessage('b'); if (rnd(2)) ch.port1.close(); }
      else { const bc = new BroadcastChannel('objs'); bc.postMessage(new Uint8Array(rnd(4096))); bc.close(); localStorage.setItem('k' + rnd(5), 'v' + n); }
    } catch (x) {}
    if (rnd(3) === 0) await sleep(rnd(6)); else await new Promise(r => setTimeout(r, 0)); } };
  await Promise.all([churn(), churn(), churn()]);
  await result('operations started', n); await sleep(2000);
  const ok = await within(fetch('/tiny?after').then(r => r.text()).then(() => new Promise((done, no) => { const r = indexedDB.open('after'); r.onsuccess = () => done('fetch and indexedDB.open still work'); r.onerror = () => no('indexedDB.open failed'); })), 10);
  await result('afterwards', ok); await stage('done'); })();""",
    "c-objects-peer": """const rnd = n => Math.floor(Math.random() * n); const bc = new BroadcastChannel('objs'); bc.onmessage = () => {}; addEventListener('storage', () => {});
addEventListener('message', e => { if (e.ports && e.ports[0]) { const p = e.ports[0]; p.onmessage = () => {}; if (rnd(2)) p.close(); } });
setInterval(() => { try { const r = indexedDB.open('churn' + rnd(3), rnd(2) + 1); r.onsuccess = () => { r.result.onversionchange = () => r.result.close(); setTimeout(() => r.result.close(), rnd(10)); }; r.onerror = e => e.preventDefault();
  const w = new SharedWorker('/sw.js'); w.port.postMessage('x'); setTimeout(() => w.port.close(), rnd(10)); localStorage.setItem('p' + rnd(5), 'x'); } catch (x) {} }, 7);""",
    "c-min": """(async () => { const mode = '%(mode)s', n = %(n)d; await stage(n + ' iframes, mode ' + mode); const rnd = k => Math.floor(Math.random() * k);
  const cross = 'http://localhost:' + location.port + '/p/c-quiet.html', same = '/p/c-quiet.html';
  for (let i = 0; i < n; i++) { const f = document.createElement('iframe');
    if (mode === 'cross-now') { f.src = cross; document.body.append(f); f.remove(); }
    else if (mode === 'same-now') { f.src = same; document.body.append(f); f.remove(); }
    else if (mode === 'cross-soon') { f.src = cross; document.body.append(f); await sleep(rnd(30)); f.remove(); }
    else if (mode === 'same-soon') { f.src = same; document.body.append(f); await sleep(rnd(30)); f.remove(); }
    else if (mode === 'resrc') { f.src = same; document.body.append(f); await sleep(rnd(15)); f.src = cross; await sleep(rnd(30)); f.remove(); }
    else if (mode === 'srcdoc') { f.src = cross; document.body.append(f); await sleep(rnd(15)); f.srcdoc = '<p>x</p>'; await sleep(rnd(30)); f.remove(); }
    else if (mode === 'empty-now') { document.body.append(f); f.remove(); }
    else if (mode === 'nested') { f.srcdoc = '<iframe src=\\'' + cross + '\\'></iframe><iframe src=\\'' + same + '\\'></iframe>'; document.body.append(f); await sleep(rnd(30)); f.remove(); }
    if (i %% 20 === 19) await sleep(5); }
  await result('iframes made and removed', n); await sleep(1500); await result('afterwards', 'the page is still running'); await stage('done'); })();""",
    "c-quiet": """document.body.append('quiet');""",
    "c-wsworker": """(async () => { const secs = %(n)d; await stage('workers that open and close WebSockets are terminated at random for ' + secs + ' s');
  const rnd = k => Math.floor(Math.random() * k); let made = 0; const until = performance.now() + secs * 1000;
  while (performance.now() < until) { const w = new Worker('/ws-worker.js'); made++; const wait = rnd(12); if (rnd(3) === 0) { w.onmessage = () => w.terminate(); } else { setTimeout(() => w.terminate(), wait); }
    if (rnd(2)) await sleep(rnd(6)); else await new Promise(r => setTimeout(r, 0)); }
  await result('workers made and terminated', made); await sleep(1500); await result('afterwards', 'the page is still running'); await stage('done'); })();""",
    "x-idbnames": """(async () => { const n = %(n)d, mib = %(mib)d; await stage(n + ' IndexedDB databases with names of ' + mib + ' M chars, then databases()'); await sleep(300);
  const big = 'a'.repeat(mib * MIB); let opened = 0;
  for (let i = 0; i < n; i++) { const said = await within(new Promise((ok, no) => { const r = indexedDB.open(big + i); r.onsuccess = () => { r.result.close(); ok('ok'); }; r.onerror = () => no(r.error); }), 20); if (said === 'ok') opened++; else { await result('open #' + i, said); break; } }
  await result('databases opened', opened + ' of ' + n);
  await result('indexedDB.databases()', await within(indexedDB.databases().then(l => l.length + ' databases listed'), 20)); await sleep(3000); await result('afterwards', 'the page is still running');
  await result('a small fetch afterwards', await within(fetch('/tiny').then(r => r.text()), 10)); await stage('done'); })();""",
    "blank": "stage('the next page loaded');",
}

WORKER = r"""const MIB = 1 << 20;
const sleep = ms => new Promise(r => setTimeout(r, ms));
const within = (p, s) => Promise.race([Promise.resolve(p).catch(e => 'threw: ' + e), sleep(s * 1000).then(() => 'NEVER SETTLED in ' + s + ' s')]);
(async () => {
  postMessage(['upload 200 MiB from a worker']);
  postMessage(['upload 200 MiB from a worker', await within(fetch('/sink?w', {method: 'POST', body: new Uint8Array(200 * MIB)}).then(r => r.text()).then(t => 'server got ' + t), 15)]);
  postMessage(['fetch 300 MiB in a worker']);
  postMessage(['fetch 300 MiB in a worker', await within(fetch('/big?mib=300&id=wf').then(r => r.arrayBuffer()).then(b => b.byteLength / MIB + ' MiB'), 40)]);
  postMessage(['sync XHR 200 MiB in a worker']);
  await sleep(300);
  let said; try { const x = new XMLHttpRequest(); x.open('GET', '/big?mib=200&id=wx', false); x.send(); said = 'returned, status ' + x.status; } catch (e) { said = 'threw: ' + e; }
  postMessage(['sync XHR 200 MiB in a worker', said]);
  postMessage(['importScripts 200 MiB']);
  await sleep(300);
  try { importScripts('/big?mib=200&id=wi'); said = 'returned'; } catch (e) { said = 'threw: ' + String(e).slice(0, 80); }
  postMessage(['importScripts 200 MiB', said]);
  postMessage(['done']);
})();
"""


def page(name: str) -> bytes:
    body = PAGES.get(name, "")
    if "%(" in body:
        body = body % {"n": N or 1000, "mib": int(os.environ.get("MIB_EACH", "16")), "ports": int(os.environ.get("PORTS", "1")), "mode": os.environ.get("MODE", "read")}
    return (PRELUDE + body + "\n</script>").encode()


def wait_close(conn: socket.socket) -> None:
    # poll, not select: select refuses descriptors past 1023.
    poller = select.poll()
    poller.register(conn, select.POLLIN | select.POLLHUP | select.POLLERR)
    while True:
        if poller.poll(1000) and not conn.recv(4096):
            return


def reply(conn: socket.socket, body: bytes, kind: bytes = b"text/plain") -> None:
    conn.sendall(b"HTTP/1.1 200 OK\r\nContent-Type: " + kind + b"\r\nCache-Control: no-store\r\n"
                 b"Access-Control-Allow-Origin: *\r\nContent-Length: " + str(len(body)).encode() + b"\r\n\r\n" + body)


def one(conn: socket.socket) -> None:
    try:
        buffered = b""
        while True:
            while b"\r\n\r\n" not in buffered:
                piece = conn.recv(65536)
                if not piece:
                    return
                buffered += piece
            head, buffered = buffered.split(b"\r\n\r\n", 1)
            lines = head.split(b"\r\n")
            method, target, _ = lines[0].decode().split(" ", 2)
            headers = {k.strip().lower(): v.strip() for k, v in
                       (line.decode("latin-1").split(":", 1) for line in lines[1:] if b":" in line)}
            path, _, query = target.partition("?")
            q = dict(urllib.parse.parse_qsl(query, keep_blank_values=True))
            if method == "POST":
                length = int(headers.get("content-length", "0"))
                got = len(buffered)
                with lock:
                    state["got"] += got
                while got < length:
                    piece = conn.recv(MIB)
                    if not piece:
                        event(f"an upload ended early, at {got // MIB} of {length // MIB} MiB")
                        return
                    got += len(piece)
                    with lock:
                        state["got"] += len(piece)
                buffered = b""
                reply(conn, f"{got // MIB} MiB".encode())
            elif path == "/report":
                key, value = q.get("k", ""), q.get("v", "")
                with lock:
                    if key == "stage":
                        state["stage"] = value
                    else:
                        reported[key] = value
                reply(conn, b"ok")
            elif path == "/tiny":
                reply(conn, b"ok")
            elif path == "/stall":
                wait_close(conn)
                return
            elif path == "/big":
                total = int(float(q.get("mib", "1")) * MIB)
                rate = float(q.get("rate", "0")) * MIB
                ident = q.get("id", "?")
                conn.sendall(b"HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\nCache-Control: no-store\r\n"
                             b"Content-Length: " + str(total).encode() + b"\r\n\r\n")
                send = total - (1 if "stall" in q else 0)
                done = 0
                start = time.monotonic()
                try:
                    while done < send:
                        n = min(MIB, send - done)
                        conn.sendall(BLOCK[:n])
                        done += n
                        with lock:
                            state["sent"] += n
                        if rate and done / rate > time.monotonic() - start:
                            time.sleep(done / rate - (time.monotonic() - start))
                    if "stall" in q:
                        wait_close(conn)
                        if ident == "victim":
                            event("the browser closed the stalled connection")
                        return
                except OSError:
                    if ident == "victim":
                        event(f"the browser closed the connection after {done // MIB} MiB")
                    return
            elif path == "/sw.js":
                reply(conn, b"onconnect = e => { const p = e.ports[0]; let got = 0; p.onmessage = m => { got++; p.postMessage(got); }; p.onmessageerror = () => p.postMessage('e'); };", b"text/javascript")
            elif path == "/ws-worker.js":
                reply(conn, b"const open = () => { const w = new WebSocket('ws://' + location.host + '/ws' + Math.random()); setTimeout(() => { try { w.close(); } catch (e) {} }, Math.random() * 4); }; open(); open(); setInterval(open, 1); postMessage(1);", b"text/javascript")
            elif path == "/worker.js":
                reply(conn, WORKER.encode(), b"text/javascript")
            elif path == "/worker-endless.js":
                reply(conn, b"importScripts('/big?mib=1500&rate=96&stall=1&id=victim');", b"text/javascript")
            else:
                if path == "/flip":
                    with lock:
                        state["flip"] = 1
                    reply(conn, b"ok")
                elif path == "/p/x-hist.html" and state.get("flip"):
                    port_now = headers.get("host", "").rsplit(":", 1)[-1]
                    conn.sendall(b"HTTP/1.1 302 Found\r\nLocation: http://localhost:" + port_now.encode()
                                 + b"/p/x-hist-b.html\r\nCache-Control: no-store\r\nContent-Length: 0\r\n\r\n")
                else:
                    reply(conn, page(path.rsplit("/", 1)[-1].split(".")[0]), b"text/html")
    except (OSError, ValueError):
        pass
    finally:
        with lock:
            state["open"] -= 1
        conn.close()


def serve(listener: socket.socket) -> None:
    while True:
        conn, _ = listener.accept()
        with lock:
            state["open"] += 1
            state["accepted"] += 1
        try:
            threading.Thread(target=one, args=(conn,), daemon=True).start()
        except RuntimeError as error:
            event(f"THE TEST SERVER could not start a thread ({error}); results past this are the server's fault")
            conn.close()


def status(pid: int, field: str) -> int:
    try:
        for line in Path(f"/proc/{pid}/status").read_text().splitlines():
            if line.startswith(field + ":"):
                return int(line.split()[1])
    except OSError:
        pass
    return 0


def fds(pid: int) -> int:
    try:
        return len(os.listdir(f"/proc/{pid}/fd"))
    except OSError:
        return 0


def renderers(root: int) -> list[int]:
    parents = {}
    for entry in os.listdir("/proc"):
        if entry.isdigit():
            try:
                parents[int(entry)] = int(Path(f"/proc/{entry}/stat").read_text().rsplit(")", 1)[1].split()[1])
            except (OSError, IndexError):
                pass
    found, frontier = [], [root]
    while frontier:
        parent = frontier.pop()
        for pid, ppid in parents.items():
            if ppid == parent:
                frontier.append(pid)
                try:
                    args = re.split(rb"[\0 ]", Path(f"/proc/{pid}/cmdline").read_bytes())
                except OSError:
                    continue
                if b"--type=renderer" in args:
                    found.append(pid)
    return found


def main() -> None:
    listener = socket.create_server(("0.0.0.0", 0), backlog=4096)
    port = listener.getsockname()[1]
    threading.Thread(target=serve, args=(listener,), daemon=True).start()
    url = f"http://127.0.0.1:{port}/p/{CASE}.html"
    profile = tempfile.mkdtemp(prefix="probe-profile-")
    log = open(os.path.join(profile, "browser.log"), "wb")
    if BROWSER == "machopo":
        binary = os.environ.get("BINARY") or str(REPO / "target" / "debug" / "machopo")
        process, to_browser, from_browser = common.start_with_pipe(
            [binary, "--remote-debugging-pipe", "--headless", "--user-data-dir", profile, *os.environ.get("FLAGS", "").split()],
            stdin=subprocess.DEVNULL, stdout=log, stderr=log)
        pipe = common.CdpPipe(process, to_browser, from_browser)
    else:
        pipe = common.ChromePipe(
            ["--headless=new", "--no-first-run", "--disable-gpu", f"--user-data-dir={profile}", "about:blank"],
            binary=Path("/usr/bin/chromium-browser"))
    try:
        root = pipe.process.pid
        if os.environ.get("NOFILE"):
            limit = os.environ["NOFILE"]
            subprocess.run(["prlimit", f"--nofile={limit}:{limit}", "-p", str(root)], check=True)
        began[0] = time.monotonic()
        session = pipe.navigate(url)
        if os.environ.get("EXTRA_TAB"):
            made = pipe.call("Target.createTarget", {"url": f"http://127.0.0.1:{port}/p/{os.environ['EXTRA_TAB']}.html"})
            print(f"# a second tab was opened: {made}")
        print(f"# {BROWSER} {CASE}: MiB; the browser's fds and threads; the server's open connections, MiB sent and received")
        seen_events = 0
        done_at = None
        for second in range(SECONDS + 1):
            kids = renderers(root)
            if KILL_AT and second == KILL_AT and kids:
                os.kill(kids[0], signal.SIGKILL)
                event(f"the harness killed renderer {kids[0]}")
            with lock:
                row = dict(state)
                fresh, seen_events = events[seen_events:], len(events)
            print(f"{second:>3} browser={status(root, 'VmRSS') // 1024:<5} renderers={sum(status(k, 'VmRSS') for k in kids) // 1024:<5} n={len(kids)}"
                  f" fds={fds(root):<5} threads={status(root, 'Threads'):<4} open={row['open']:<5} sent={row['sent'] // MIB:<5}"
                  f" got={row['got'] // MIB:<5} {row['stage']}", flush=True)
            for line in fresh:
                print(f"    # {line}", flush=True)
            if pipe.process.poll() is not None:
                print("# the browser ended")
                break
            if row["stage"] == "done":
                done_at = done_at or second
                if second >= done_at + 3:
                    break
            time.sleep(1)
        for key, value in reported.items():
            print(f"#   {key:<44} {value}")
        try:
            alive = pipe.call("Runtime.evaluate", {"expression": "JSON.stringify(window.R || null)", "returnByValue": True},
                              session, timeout=5)["result"].get("value")
            print(f"# the page answers a script evaluation at the end: {alive}")
        except (RuntimeError, KeyError) as error:
            print(f"# the page does NOT answer a script evaluation at the end: {error}")
        print(f"# renderers alive at the end: {len(renderers(root))}; connections the server accepted: {state['accepted']}")
    finally:
        pipe.close(grace=5)
        log.close()
        errors = subprocess.run(f"sed 's/\\x1b\\[[0-9;]*m//g' {profile}/browser.log | grep -a -E ' (ERROR|WARN) ' | "
                                "sed -E 's/^[^ ]+ +//; s/url=[^ ]+//; s/[0-9]{3,}/N/g' | cut -c1-200 | sort | uniq -c | sort -rn | head -8",
                                shell=True, capture_output=True, text=True).stdout
        print("# the browser's warnings and errors (count, text):")
        print(errors.rstrip() or "#   none")
        print(f"# log: {profile}/browser.log")


main()
