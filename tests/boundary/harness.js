// The boundary suite's helpers for its pages. A check reports to the
// suite's server as it starts and as it settles, so that a page whose
// thread stops answering has still said how far it got.

const MIB = 1 << 20;
const sleep = ms => new Promise(resolve => setTimeout(resolve, ms));
// Without a referrer: a page whose URL a scenario makes long is to have its
// reports arrive as they would from any page. The answer's body is let go
// at once: one unread holds what its pipe holds until it is collected.
const report = query => fetch('/report?' + query, { referrerPolicy: 'no-referrer' })
  .then(response => response.body && response.body.cancel()).catch(() => {});

// The other site: the server is at both, and a page at one has its frames
// of the other in another renderer.
const OTHER = 'http://' + (location.hostname === 'localhost' ? '127.0.0.1' : 'localhost') + ':' + location.port;

// `promise` is to settle as `want` (its value as a string, `threw …` if it
// is rejected) within `seconds`: the check `name` passes, else fails with
// what it got. A function is called once the check has said it is pending:
// for what blocks the thread (a synchronous XHR), which then says nothing
// more. What it got, either way.
async function expect(name, promise, want, seconds = 30) {
  const check = 'check=' + encodeURIComponent(name);
  // Handled now: one rejected while the check reports isn't uncaught.
  const told = value => Promise.resolve(value).then(String, error => 'threw ' + error);
  let settled = typeof promise === 'function' ? null : told(promise);
  await report(check + '&state=pending');
  if (!settled) {
    await sleep(0);
    try {
      settled = told(promise());
    } catch (error) {
      settled = told(Promise.reject(error));
    }
  }
  const got = await Promise.race([
    settled,
    sleep(seconds * 1000).then(() => 'never settled in ' + seconds + ' s'),
  ]);
  const state = got === want ? 'pass' : 'fail';
  await report(check + '&state=' + state + '&detail=' + encodeURIComponent(got));
  return got;
}

// What the page didn't catch goes in the run's notes: a page that throws
// before it is done says why.
addEventListener('error', event => report('error=' + encodeURIComponent(event.message)));
addEventListener('unhandledrejection', event => report('error=' + encodeURIComponent(String(event.reason))));

// The page is done: the run ends a moment later.
const done = () => report('done');

// An `<img>` of `mib` MiB of zeros (not an image): `load` or `error`.
function image(mib, more = '') {
  return new Promise(resolve => {
    const img = new Image();
    img.onload = () => resolve('load');
    img.onerror = () => resolve('error');
    img.src = '/big?mib=' + mib + more + '&n=' + Math.random();
    (window.kept ||= []).push(img);
  });
}

// A `<script>` of `mib` MiB of zeros: `load` or `error` (zeros are no
// script: one that loads throws on `window` as it runs, not here).
function script(mib, more = '') {
  return new Promise(resolve => {
    const element = document.createElement('script');
    element.onload = () => resolve('load');
    element.onerror = () => resolve('error');
    element.src = '/big?mib=' + mib + more + '&n=' + Math.random();
    document.body.append(element);
  });
}

// What the server answers an upload of `mib` MiB with.
const upload = mib =>
  fetch('/sink', { method: 'POST', body: new Uint8Array(mib * MIB) }).then(response => response.text());

// An iframe of `url` in this page, once it has loaded.
function frame(url) {
  return new Promise(resolve => {
    const element = document.createElement('iframe');
    element.onload = () => resolve(element);
    element.src = url;
    document.body.append(element);
  });
}

// The next `message` event at `target` (a window, port, worker) whose data
// `accepts`.
function message(target, accepts = () => true) {
  return new Promise(resolve => {
    const listener = event => {
      if (accepts(event.data)) {
        target.removeEventListener('message', listener);
        resolve(event);
      }
    };
    target.addEventListener('message', listener);
    if (target.start) target.start();
  });
}

// How many `message` events `target` got (as a string), once it has `n`.
// With `want`, each must be it (a `messageerror`'s answer isn't): the first
// that isn't is the result.
function answers(target, n, want) {
  return new Promise(resolve => {
    let got = 0;
    target.addEventListener('message', event => {
      if (want !== undefined && String(event.data) !== String(want)) resolve('got ' + event.data);
      else if (++got === n) resolve(String(got));
    });
    if (target.start) target.start();
  });
}

// After `n` frames.
function frames(n) {
  return new Promise(resolve => {
    const step = () => (--n <= 0 ? resolve() : requestAnimationFrame(step));
    requestAnimationFrame(step);
  });
}

// Turns the server's switch `name` on (a page's `?flip=` redirects after).
const flip = name => fetch('/flip?name=' + encodeURIComponent(name));

// A tab of its own (another renderer) at `url`: the harness opens it, as
// a page's `window.open()` without a click is blocked in Chrome.
const tab = url => report('tab=' + encodeURIComponent(new URL(url, location.href).href));
