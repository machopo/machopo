# The boundary suite

What pages do to the browser through their renderers, and what it does to
the browser: bodies larger than a message, many loads or objects at once,
frames and workers coming and going. Each `*.toml` here is a scenario; its
page is in `pages/`. Run them with:

```sh
python3 scripts/test.py boundary                    # all of them
python3 scripts/test.py boundary image              # names containing "image"
python3 scripts/test.py boundary --browser chrome   # in Chrome for Testing, as a reference
python3 scripts/test.py boundary --explore 20       # 20 new seeds of the random actions
python3 scripts/test.py boundary --in-process-gpu   # Viz threads of the browser's, not a GPU process
python3 scripts/boundary/boundary_test.py           # the harness's own tests
```

Each scenario runs in a machopo of its own, as the `ci` profile builds it
(release, with debug assertions and overflow checks: some scenarios end
otherwise in a debug build), headless, driven through its DevTools pipe,
Viz in a GPU process of its own, whose memory isn't the browser's and
isn't read: the scenarios' expectations of the browser's memory are those
of a browser without Viz. With `--in-process-gpu` Viz is threads of the
browser's, and what it keeps (the GPU's memory too, on a GPU that shares
the system's) counts as the browser's.
Its tab loads the page from the suite's server; once a second the harness
reads the browser's memory and open files. The run ends a moment after the
page says it is done, at the scenario's timeout, or a moment after the
tab's renderer goes; then the page is asked
to run a script. machopo is asked what it kept for each renderer against
the renderer's budgets (`Machopo.getRendererBudgets`), and the most of each
is recorded; then its tabs are closed but a new blank one, and it has 5 s
for the renderers that ended to have given it all back. Then machopo is
closed. Each renderer's memory is read too, and recorded, not compared. Results and logs go to
`target/boundary-results/`; with `--browser chrome`, each line is followed
by machopo's last run of the scenario.

A run ends with a set of tags, each a way it failed; none is a pass:

| Tag | What happened |
| --- | --- |
| `renderer-gone:<target>:<status>[:<reason>]` | A renderer went, as `Target.targetCrashed` says: `<target>` is `page` (the tab's) or `iframe` (a frame's of another site), `<status>` Chrome's termination status (`killed`, `crashed`, `abnormal`, `oom`, ...), `<reason>` the browser's reason when it ended the renderer for what it sent (`Channel`, `UnknownLoader`, ...), or `QueueFull` when it ended for what waited past a queue's limit (`killed:QueueFull` for the browser's queue to it, `abnormal:QueueFull` for its own to the browser). |
| `browser-memory` | The browser grew by more than the scenario's limit: from its memory before the page loaded to its peak during the run. |
| `browser-files` | The browser had more files open (sockets, pipes; on Windows, handles of any kind) than before the page loaded, by more than the scenario's limit. |
| `browser-ended` | The browser ended before the run did. |
| `watchdog` | The browser had more than 6 GiB, and the harness ended it. |
| `page:<check>` | A check the page made (below) failed, or never settled. |
| `not-done` | The page didn't say it was done within the timeout. |
| `unresponsive` | The page didn't answer a script at the end. |
| `budget:<item>:over` | What machopo kept for a renderer of `<item>` (`blobs`, the blobs it made) was at its most past the renderer's budget: what is charged is checked against it, so this is the accounting gone wrong. |
| `budget:<item>:held` | A renderer that ended once its tab closed hadn't given all of `<item>` back 5 s after. |

## A scenario

```toml
# What the page does, and why it is here: a comment is the place.
page = "image-over-a-message.html"   # in pages/
seed = 7                             # for a page that makes a list of actions from one (`?seed=7`)
timeout = 60                         # seconds for the page to be done (default 60)
memory_limit_mib = 128               # how much the browser may grow (default 128); say why if more
files_limit = 256                    # how many more files it may have open (default 256)

# What it ends with now. None: it is to pass.
[expected]
result = ["page:an image of 200 MiB settles", "browser-memory"]
limitation = "網路"                  # the section of docs/limitations.md that says why

# Another platform's, where it ends otherwise ("linux", "mac", "win"):
# its keys take the place of those above.
[expected.win]
result = ["renderer-gone:page:oom"]
```

- **As it is now**: a scenario that fails is expected to fail the way it
  does, as WPT's expectations are. Anything else fails the run: failing
  another way (or one more way), and passing. The change that makes one
  pass, or fail otherwise, updates its expectation.
- **An expected failure names its limitation**: the `##` section of
  `docs/limitations.md` that describes it, which the harness checks is
  there.
- **Intermittent**: a list of results, any of which is expected, with
  `intermittent = "…"` saying what was found about why it varies:

  ```toml
  [expected]
  result = [["renderer-gone:page:killed:QueueFull"], []]
  intermittent = "whether the four bodies are queued for the renderer at the same time"
  limitation = "隔離"
  ```

- **Just past the limit it is about**: a message may carry 128 MiB, so a
  scenario about that moves 200 MiB, not gigabytes: the memory limit is the
  same either way, and a smaller one runs faster and stays far from the
  watchdog.
- **Not what WPT tests**: what a page can see by itself (an event that
  never fires, a value it shouldn't have) is WPT's, and goes in
  `tests/wpt/include.txt` if WPT tests it; a scenario keeps what only the
  outside sees: renderers ended, the browser's memory, a page that stops
  answering.
- **Passing in Chrome**: a new scenario runs in Chrome too
  (`--browser chrome`), where it is to pass: a scenario Chrome fails says
  in a comment why it stays.

## Random actions

`pages/random-actions.html` takes, from its seed, three thousand of the
actions a page that keeps to the rules may take: frames of both sites
made, navigated, removed and sent messages and ports; workers, ports,
WebSockets and databases made, used and ended. The list is the seed's
alone (each action, what it is done to, whether it waits after); only how
it interleaves with the browser varies. At the end each frame of the frame
page and each worker is to answer. The `random-actions-*` scenarios are
four seeds of it (three chosen, one that `--explore` found); `--explore N` runs N new seeds, each as those run,
expected to pass or to fail as one of those is expected to (a failure they
record is no news), and prints the seeds that end otherwise, then how many
ended each way. A seed that ends otherwise is kept as a scenario of its
own, with its seed and how it fails now. A run's
notes say how far the list got (`the page's list got to step I of N`):
its actions' messages go on after the step that sent them, so it is where
to look from. A seed that failed may pass when run again, as the
interleaving is the run's.

## A page

A page loads `/harness.js`, makes its checks with `expect`, and says it is
done with `done()`:

```js
await expect('an image of 200 MiB settles', image(200), 'error');
done();
```

`expect(name, promise, want, seconds = 30)` reports the check as pending,
waits for `promise` to settle (its value as a string; `threw …` if it is
rejected; `never settled in N s` past `seconds`), and reports whether that
is `want`. A function in place of the promise is called once the check has
said it is pending: for what blocks the thread (a synchronous XHR), or what
may end the renderer at once. A page whose thread stops answering leaves
its check pending, which fails it. What a page doesn't catch goes in the
run's notes. The other helpers (`image`, `script`, `upload`, `frame`,
`message`, `answers`, `frames`, `flip`, `tab`, `OTHER`) are described in
`harness.js`.

A page that needs another tab calls `tab(url)`: the harness opens it with
`Target.createTarget` (Chrome blocks a `window.open()` without a click).
Pages in either tab report to the same server, and either may say it is
done.

The server (`scripts/boundary/server.py`, whose docstring lists what it
serves) is at `127.0.0.1` and `localhost`, which are different sites: a
page at one has its frames of the other in another renderer. The
browsers resolve every `*.test` host to it as well, for a page that needs
more hosts (a browser sends a host six requests at once). What the
server does is chosen by the URL a page asks for: bodies of a size, at a
rate, stalled or gzipped, a request never answered, a huge header,
WebSockets, uploads counted and dropped, and a redirect a page turns on
(`?flip=`).
