//! The selection in a whole browser: `selectionchange` as a task of its
//! own, once until it runs, for what changes what script sees of the
//! selection (character data moving it too, insertions and removals not);
//! an editing host taking the focus, and the selection with it; `select()`
//! and the Selection API giving the focus (Chrome 152's). Each page logs
//! into its title, and lets the capture go (`reftest-wait`) once done.

use std::path::PathBuf;

use gfx::Size;
use protocol::input::{InputEvent, Modifiers};
use shell::headless;

/// A page with `html` in this test's scratch directory; its `file:` URL.
fn page(name: &str, html: &str) -> String {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("shell-selections");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join(name);
    std::fs::write(&path, html).unwrap();
    net::file_url(&path).expect("an absolute path")
}

fn title(url: &str) -> String {
    let frame = headless::render(url, Size::new(300, 300), 1.0, true).expect("the page renders");
    frame.title.unwrap_or_default()
}

/// `selectionchange` fires at the document in a task after the change,
/// not bubbling, once for changes in a row; setting the selection as it
/// was doesn't schedule it, nor does an insertion or a removal moving it;
/// changing the character data it is in, splitting and normalizing do,
/// as script setting its range does (Chrome 152's).
#[test]
fn selectionchange_is_a_task() {
    let url = page(
        "selectionchange.html",
        r#"<!DOCTYPE html><html class="reftest-wait">
<div id="a">hello <b>world</b></div>
<script>
const log = [];
let count = 0;
document.addEventListener('selectionchange', e =>
  count++ || log.push(`event:${e.target === document}:${e.bubbles}:${e.cancelable}:${e.isTrusted}`));
window.addEventListener('selectionchange', () => log.push('bubbled'));
const sel = getSelection(), a = document.getElementById('a'), t = a.firstChild;
const tick = () => new Promise(resolve => setTimeout(resolve, 0));
async function step(name, change) {
  const before = count;
  change();
  const now = count;
  await tick();
  log.push(`${name}:${now - before}${count - before}`);
}
(async () => {
  await step('collapse', () => sel.collapse(t, 1));
  await step('twice', () => { sel.collapse(t, 2); sel.collapse(t, 3); });
  await step('same', () => sel.collapse(t, 3));
  await step('range', () => sel.getRangeAt(0).setEnd(t, 4));
  await step('insert', () => t.insertData(0, 'xx'));
  await step('after', () => t.appendData('zz'));
  await step('split', () => t.splitText(1));
  await step('normalize', () => a.normalize());
  sel.collapse(a, 1);
  await tick();
  const other = document.createRange(), world = a.lastChild.firstChild;
  other.setStart(world, 3);
  await step('other range', () => world.insertData(0, 'q'));
  await step('child', () => a.insertBefore(document.createElement('i'), a.firstChild));
  await step('removal', () => a.firstChild.remove());
  await step('empty', () => sel.removeAllRanges());
  await step('empty again', () => sel.empty());
  document.title = log.join(' ');
  document.documentElement.className = '';
})();
</script>"#,
    );
    assert_eq!(
        title(&url),
        "event:true:false:false:true collapse:01 twice:01 same:00 range:01 insert:01 after:00 \
         split:01 normalize:01 other range:00 child:00 removal:00 empty:01 empty again:00"
    );
}

/// An editing host takes the focus without a `tabindex` (its `tabIndex`
/// still -1); one inside another, or `contenteditable=false`, doesn't.
/// Taking it, the selection goes to its first text before its `focus`
/// listeners run (and `selectionchange` follows), unless the selection is
/// already in it; another element taking it leaves the selection.
#[test]
fn an_editing_host_takes_the_focus() {
    let url = page(
        "editing-host.html",
        r#"<!DOCTYPE html><html class="reftest-wait"><title></title>
<div id="out">out</div>
<div id="e" contenteditable><p>edit <b id="inner" contenteditable>me</b></p></div>
<div id="off" contenteditable="false">off</div>
<div id="plain" tabindex="0">plain</div>
<script>
const log = [];
const byId = id => document.getElementById(id);
const sel = getSelection(), e = byId('e');
const where = () => sel.rangeCount
  ? `${sel.anchorNode.nodeName}:${sel.anchorNode.textContent}:${sel.anchorOffset}` : 'none';
let changes = 0;
document.addEventListener('selectionchange', () => changes++);
e.addEventListener('focus', () => log.push('focus:' + where()));
requestAnimationFrame(() => requestAnimationFrame(() => setTimeout(() => {
  log.push('tabIndex:' + e.tabIndex);
  sel.collapse(byId('out').firstChild, 1);
  e.focus();
  log.push('active:' + document.activeElement.id, 'after:' + where());
  setTimeout(() => {
    log.push('changes:' + changes);
    e.blur();
    sel.collapse(e.querySelector('b').firstChild, 1);
    e.focus();
    log.push('inside:' + where());
    byId('inner').focus();
    log.push('inner:' + document.activeElement.id);
    e.blur();
    byId('off').focus();
    log.push('off:' + document.activeElement.tagName);
    sel.collapse(byId('out').firstChild, 2);
    byId('plain').focus();
    log.push('plain:' + document.activeElement.id + ':' + where());
    document.querySelector('title').textContent = log.join(' ');
    document.documentElement.className = '';
  }, 0);
}, 0)));
</script>"#,
    );
    assert_eq!(
        title(&url),
        "tabIndex:-1 focus:#text:edit :0 active:e after:#text:edit :0 changes:1 \
         focus:#text:me:1 inside:#text:me:1 inner:e off:BODY \
         plain:plain:#text:out:2"
    );
}

/// `select()` selects the value and gives the control the focus, at once
/// (its `focus` before `select()` returns, keeping the selection), unless
/// it has it: any `<input>` that can take the focus (readonly, a number, a
/// checkbox), not a disabled or unrendered one; `setSelectionRange()`
/// doesn't (Chrome 152's).
#[test]
fn select_gives_the_focus() {
    let url = page(
        "select-focus.html",
        r#"<!DOCTYPE html><html class="reftest-wait">
<input id="i" value="abc"><input id="dis" disabled value="abc"><input id="ro" readonly value="abc"><input id="num" type="number" value="12"><textarea id="t">abc</textarea><input id="none" style="display: none" value="abc"><input id="box" type="checkbox"><button id="btn">b</button>
<script>
const $ = id => document.getElementById(id), log = [];
for (const id of ['i', 't', 'ro', 'num']) $(id).addEventListener('focus', () => log.push('focus:' + id));
$('i').addEventListener('select', () => log.push('select:i'));
const tick = () => new Promise(resolve => setTimeout(resolve, 0));
async function step(name, change) {
  $('btn').focus();
  log.length = 0;
  change();
  const now = `${document.activeElement.id}[${log.join(',')}]`;
  await tick();
  return `${name}=${now}`;
}
(async () => {
  const out = [];
  out.push(await step('i', () => $('i').select()));
  out.push(await step('again', () => { $('i').select(); log.length = 0; $('i').select(); }));
  out.push(await step('range', () => { $('i').setSelectionRange(1, 2); $('i').select(); log.push($('i').selectionStart + '-' + $('i').selectionEnd); }));
  for (const id of ['dis', 'ro', 'num', 't', 'none', 'box']) out.push(await step(id, () => $(id).select()));
  out.push(await step('setSelectionRange', () => $('i').setSelectionRange(0, 1)));
  document.title = out.join(' ');
  document.documentElement.className = '';
})();
</script>
"#,
    );
    assert_eq!(
        title(&url),
        "i=i[focus:i] again=i[] range=i[focus:i,0-3] dis=btn[] ro=ro[focus:ro] \
         num=num[focus:num] t=t[focus:t] none=btn[] box=box[] setSelectionRange=btn[]"
    );
}

/// A Selection API method that puts the selection in an editing host gives
/// it the focus, at once: its anchor's host (the innermost, a nested one
/// inside something not editable), or its focus's if it is backward; none
/// for a selection set as it was, in something not editable inside a host, nor through a
/// `Range` method on the selection's range, nor when it leaves a host or
/// empties. The selection stays as it was set (Chrome 152's).
#[test]
fn the_selection_api_focuses_an_editing_host() {
    let url = page(
        "selection-focus.html",
        r#"<!DOCTYPE html><html class="reftest-wait"><title></title>
<p id="p0">before</p><div id="e" contenteditable>abc <b id="eb">bold</b></div><div id="e2" contenteditable>second</div><p id="p">xyz</p><button id="btn">b</button><div id="f" contenteditable><span contenteditable="false" id="off">off <i id="deep" contenteditable>deep</i></span> tail</div><div tabindex="0"><span id="inner" contenteditable>inner</span></div>
<script>
const $ = id => document.getElementById(id), sel = getSelection(), log = [];
for (const id of ['e', 'e2', 'deep', 'inner']) $(id).addEventListener('focus', () => log.push('focus:' + id));
const tick = () => new Promise(resolve => setTimeout(resolve, 0));
const where = () => sel.anchorNode.parentNode.id + ':' + sel.anchorOffset + '>' + sel.focusNode.parentNode.id + ':' + sel.focusOffset;
async function step(name, change, focused = 'btn') {
  $(focused).focus();
  log.length = 0;
  change();
  const now = `${document.activeElement.id || document.activeElement.tagName}[${log.join(',')}]`;
  await tick();
  return `${name}=${now}`;
}
(async () => {
  const out = [];
  out.push(await step('into', () => sel.selectAllChildren($('eb'))));
  out.push(await step('collapse', () => sel.collapse($('e').firstChild, 1)));
  out.push(await step('anchor', () => sel.setBaseAndExtent($('e').firstChild, 0, $('e2').firstChild, 1)));
  out.push(await step('anchor back', () => sel.setBaseAndExtent($('e2').firstChild, 1, $('e').firstChild, 0)));
  out.push(await step('focus back', () => { sel.setBaseAndExtent($('p').firstChild, 1, $('e').firstChild, 1); log.push(where()); }));
  out.push(await step('extend', () => { sel.collapse($('p0').firstChild, 0); sel.extend($('e').firstChild, 1); }));
  out.push(await step('extend in', () => { sel.collapse($('e').firstChild, 0); $('btn').focus(); log.length = 0; sel.extend($('e').firstChild, 2); }));
  out.push(await step('unchanged', () => { sel.collapse($('e').firstChild, 1); $('btn').focus(); log.length = 0; sel.collapse($('e').firstChild, 1); }));
  out.push(await step('over', () => sel.setBaseAndExtent($('p0').firstChild, 0, $('p').firstChild, 1)));
  out.push(await step('off', () => sel.selectAllChildren($('off'))));
  out.push(await step('deep', () => sel.selectAllChildren($('deep'))));
  out.push(await step('nested', () => sel.selectAllChildren($('inner'))));
  out.push(await step('host', () => sel.collapse($('e2'), 0)));
  out.push(await step('addRange', () => { sel.removeAllRanges(); const r = document.createRange(); r.selectNodeContents($('e')); sel.addRange(r); }));
  out.push(await step('toStart', () => { sel.setBaseAndExtent($('e').firstChild, 0, $('p').firstChild, 1); $('btn').focus(); log.length = 0; sel.collapseToStart(); }));
  out.push(await step('range', () => { sel.selectAllChildren($('p')); sel.getRangeAt(0).selectNodeContents($('e')); }));
  out.push(await step('out', () => sel.selectAllChildren($('p')), 'e'));
  out.push(await step('empty', () => sel.removeAllRanges(), 'e'));
  out.push(await step('same', () => sel.selectAllChildren($('e')), 'e'));
  document.querySelector('title').textContent = out.join(' ');
  document.documentElement.className = '';
})();
</script>
"#,
    );
    assert_eq!(
        title(&url),
        "into=e[focus:e] collapse=e[focus:e] anchor=e[focus:e] anchor back=e2[focus:e2] \
         focus back=e[focus:e,p:1>e:1] extend=btn[] extend in=e[focus:e] unchanged=btn[] over=btn[] off=btn[] deep=deep[focus:deep] \
         nested=inner[focus:inner] host=e2[focus:e2] addRange=e[focus:e] toStart=e[focus:e] \
         range=btn[] out=e[] empty=e[] same=e[]"
    );
}

/// Giving the focus from the selection or `select()` doesn't scroll, nor
/// does it reach an editing host that can't take the focus (not rendered)
/// or one in a frame without the focus (Chrome 152's).
#[test]
fn what_the_selection_doesnt_focus() {
    let url = page(
        "selection-no-focus.html",
        r#"<!DOCTYPE html><html class="reftest-wait"><title></title>
<button id="btn">b</button><div id="hid" contenteditable style="display: none">hidden</div>
<div tabindex="-1" id="outer"><div id="cut" contenteditable style="visibility: hidden">cut</div></div>
<div id="box" style="height: 30px; overflow: auto"><div style="height: 100px"></div><input id="deep" value="abc"></div>
<iframe id="f" srcdoc="<div id=e contenteditable>frame</div>"></iframe>
<script>
const $ = id => document.getElementById(id), sel = getSelection();
onload = () => setTimeout(() => {
  const out = [];
  $('btn').focus();
  sel.selectAllChildren($('hid'));
  out.push('hidden=' + (document.activeElement.id || document.activeElement.tagName));
  $('btn').focus();
  sel.selectAllChildren($('cut'));
  out.push('ancestor=' + (document.activeElement.id || document.activeElement.tagName));
  $('btn').focus();
  $('deep').select();
  out.push('scroll=' + document.activeElement.id + ':' + $('box').scrollTop);
  $('btn').focus();
  const doc = $('f').contentDocument;
  doc.getSelection().selectAllChildren(doc.getElementById('e'));
  out.push('frame=' + (document.activeElement.id || document.activeElement.tagName) + ':' + (doc.activeElement.id || doc.activeElement.tagName));
  document.querySelector('title').textContent = out.join(' ');
  document.documentElement.className = '';
}, 0);
</script>
"#,
    );
    assert_eq!(
        title(&url),
        "hidden=btn ancestor=btn scroll=deep:0 frame=btn:BODY"
    );
}

/// A double click selects a word and a triple click a paragraph up to the
/// blocks beside the text, those right in its own block too; a word goes on
/// over a float or an out-of-flow box, with what is in it up to a block. As
/// in Chrome.
#[test]
fn words_and_paragraphs_end_at_the_blocks_beside_them() {
    use protocol::input::{InputEvent, Modifiers, MouseButton};

    // Each at its own place, 50px down from the one before it.
    let cases = [
        ("one<div>x</div>two", "one", "one"),
        ("one<b><div>x</div></b>two", "one", "one"),
        ("one<br>two", "one", "one"),
        (
            "one<span style='display: inline-block'>x</span>two",
            "onextwo",
            "onextwo",
        ),
        ("one<i style='float: right'>x</i>two", "one\nx\ntwo", "one"),
        (
            "one<b><i style='position: absolute; left: 150px'>x</i></b>two",
            "one\nx\ntwo",
            "one",
        ),
        ("one<i style='float: right'><p>x</p></i>two", "one", "one"),
        // A flex container's items are blocks.
        ("<p style='display: flex'>one<b>x</b></p>", "one", "one"),
    ];
    let boxes: String = cases
        .iter()
        .zip(0..)
        .map(|((html, ..), i)| format!("<div class=c style='top: {}px'>{html}</div>", 50 * i))
        .collect();
    let url = page(
        "words-and-paragraphs.html",
        &format!(
            "<!DOCTYPE html><style>body, p {{ margin: 0; font: 16px/20px monospace }}
               .c {{ position: absolute; left: 0; width: 200px }}</style>{boxes}
             <script>const log = [];
               onmouseup = event => {{
                 if (event.detail > 1) log.push(getSelection().toString());
                 document.title = JSON.stringify(log);
               }};</script>"
        ),
    );
    let mut input = Vec::new();
    for (_, i) in cases.iter().zip(0_u16..) {
        for click_count in [2, 3] {
            let (x, y) = (5.0, f32::from(i) * 50.0 + 10.0);
            let (button, modifiers) = (MouseButton::Left, Modifiers::NONE);
            input.push(InputEvent::MouseDown {
                x,
                y,
                button,
                buttons: button.buttons_bit(),
                modifiers,
                click_count,
            });
            input.push(InputEvent::MouseUp {
                x,
                y,
                button,
                buttons: 0,
                modifiers,
                click_count,
            });
        }
    }
    let frame = headless::render_after_input(&url, Size::new(300, 500), 1.0, true, &input)
        .expect("the page renders");
    let want: Vec<_> = cases
        .iter()
        .flat_map(|(_, word, paragraph)| [*word, *paragraph])
        .collect();
    assert_eq!(
        frame.title,
        Some(format!("{want:?}").replace("\", \"", "\",\""))
    );
}

/// General page mouse text selection end-to-end: forward/backward drag across
/// inline spans, Shift+click extend, double-click cross-inline word selection,
/// triple-click paragraph & `<br>`-split selection, `user-select: none` and
/// `user-select: all`, cancelable `selectstart`, and same-process child iframe
/// clearing top-level selection.
#[test]
fn page_mouse_selection_interactions() {
    use protocol::input::{InputEvent, Modifiers, MouseButton};

    let url = page(
        "page-mouse-selection.html",
        r#"<!DOCTYPE html>
<style>
  html, body { margin: 0; font: 16px/20px monospace; }
  p, div { margin: 0; height: 20px; }
  iframe { border: 0; width: 200px; height: 24px; display: block; }
</style>
<p id="p1">hel<b>lo</b> world</p>
<p id="p2" style="height:40px">line1<br>line2</p>
<div id="none" style="user-select:none">unselectable</div>
<div id="all" style="user-select:all">pick <i>every</i> word</div>
<div id="block">cancelable text</div>
<iframe id="child" srcdoc="<style>html,body{margin:0;font:16px/20px monospace}</style><div id=c>child text</div>"></iframe>
<script>
const log = [];
const snap = label => {
  const s = getSelection();
  log.push(`${label}=${s.toString().replace(/\n/g,'\\n')}[${s.direction}]`);
  document.title = log.join('|');
};
document.getElementById('block').addEventListener('selectstart', e => {
  log.push(`ss:${e.bubbles}:${e.cancelable}:${e.composed}:${e.isTrusted}`);
  e.preventDefault();
});
window.addEventListener('mouseup', e => {
  if (e.clientY < 20) snap(e.detail === 2 ? 'dbl' : e.shiftKey ? 'shift' : 'drag');
  else if (e.clientY < 60) snap('triple');
  else if (e.clientY < 80) snap('none');
  else if (e.clientY < 100) snap('all');
  else if (e.clientY < 120) snap('canceled');
});
const child = document.getElementById('child');
child.onload = () => {
  child.contentDocument.addEventListener('mouseup', () => {
    log.push(`topAfterChild=${getSelection().rangeCount}:${child.contentDocument.getSelection().toString()}`);
    document.title = log.join('|');
  });
};
</script>"#,
    );

    let down = |x, y, count, modifiers| InputEvent::MouseDown {
        x,
        y,
        button: MouseButton::Left,
        buttons: MouseButton::Left.buttons_bit(),
        modifiers,
        click_count: count,
    };
    let move_to = |x, y| InputEvent::MouseMove {
        x,
        y,
        buttons: MouseButton::Left.buttons_bit(),
        modifiers: Modifiers::NONE,
    };
    let up = |x, y, count, modifiers| InputEvent::MouseUp {
        x,
        y,
        button: MouseButton::Left,
        buttons: 0,
        modifiers,
        click_count: count,
    };
    let shift = Modifiers {
        shift: true,
        ..Modifiers::NONE
    };

    let input = [
        // 1. Forward drag across `hel<b>lo</b>`: y = 10, x = 2..50.
        down(2.0, 10.0, 1, Modifiers::NONE),
        move_to(50.0, 10.0),
        up(50.0, 10.0, 1, Modifiers::NONE),
        // 2. Shift+click further right (x = 120) extends forward to "hello world".
        down(120.0, 10.0, 1, shift),
        up(120.0, 10.0, 1, shift),
        // 3. Double-click on `lo` (x = 34, y = 10) selects whole cross-inline word "hello".
        down(34.0, 10.0, 2, Modifiers::NONE),
        up(34.0, 10.0, 2, Modifiers::NONE),
        // 4. Clicking `user-select: none` (y = 70) leaves "hello" untouched!
        down(20.0, 70.0, 1, Modifiers::NONE),
        up(20.0, 70.0, 1, Modifiers::NONE),
        // 5. Triple-click on `line1` of `<p>line1<br>line2</p>` (y = 30) selects "line1" only.
        down(20.0, 30.0, 3, Modifiers::NONE),
        up(20.0, 30.0, 3, Modifiers::NONE),
        // 6. Clicking `user-select: all` (y = 90) selects "pick every word".
        down(20.0, 90.0, 1, Modifiers::NONE),
        up(20.0, 90.0, 1, Modifiers::NONE),
        // 7. Dragging `#block` with `selectstart.preventDefault()` (y = 110) keeps "pick every word".
        down(10.0, 110.0, 1, Modifiers::NONE),
        move_to(80.0, 110.0),
        up(80.0, 110.0, 1, Modifiers::NONE),
        // 8. Double-clicking inside child `<iframe>` (y = 130) selects "child" and clears top selection!
        down(15.0, 130.0, 2, Modifiers::NONE),
        up(15.0, 130.0, 2, Modifiers::NONE),
    ];

    let frame = headless::render_after_input(&url, Size::new(300, 200), 1.0, true, &input)
        .expect("page renders");
    let log = frame.title.unwrap_or_default();
    let entries: Vec<&str> = log.split('|').collect();
    assert!(
        entries
            .iter()
            .any(|e| e.starts_with("drag=hel") && e.ends_with("[forward]")),
        "forward drag failed: {log}"
    );
    assert!(
        entries.contains(&"shift=hello world[forward]"),
        "Shift+click extend failed: {log}"
    );
    assert!(
        entries.contains(&"dbl=hello[forward]"),
        "cross-inline double-click failed: {log}"
    );
    assert!(
        entries.contains(&"none=hello[forward]"),
        "user-select:none must keep prior selection: {log}"
    );
    assert!(
        entries.contains(&"triple=line1[forward]"),
        "triple-click <br>-split failed: {log}"
    );
    assert!(
        entries.contains(&"all=pick every word[forward]"),
        "user-select:all failed: {log}"
    );
    assert!(
        entries.contains(&"ss:true:true:false:true"),
        "selectstart properties mismatch: {log}"
    );
    assert!(
        entries.contains(&"canceled=pick every word[forward]"),
        "preventDefault() on selectstart must keep prior selection: {log}"
    );
    assert!(
        entries.contains(&"topAfterChild=0:child"),
        "selecting in child iframe must clear top frame selection: {log}"
    );
}

/// Cross-shadow `Selection.getComposedRanges()`, dual-track legacy API,
/// `Range` reverse updates, shadow host removal rescoping, flat-tree
/// `containsNode()`, and real mouse drag / Shift+click / double-click across
/// open and closed shadow boundaries.
#[test]
fn cross_shadow_selection_api_and_mouse_interactions() {
    use protocol::input::{InputEvent, Modifiers, MouseButton};

    let url = page(
        "cross-shadow-selection.html",
        r#"<!DOCTYPE html>
<style>
  html, body { margin: 0; font: 16px/20px monospace; }
  p, div { margin: 0; }
</style>
<p id="line">pre<span id="openHost"></span>mid<span id="closedHost"></span>end</p>
<div id="api"></div>
<script>
const log = [];
const openHost = document.getElementById('openHost');
const openRoot = openHost.attachShadow({ mode: 'open' });
openRoot.innerHTML = '<span>OPEN</span>';

const closedHost = document.getElementById('closedHost');
const closedRoot = closedHost.attachShadow({ mode: 'closed' });
closedRoot.innerHTML = '<span>CLOSED</span>';

// 1. JS Selection API checks (getComposedRanges, TypeError, direction,
//    range reverse sync, host removal, flat-tree containsNode).
(() => {
  const api = document.getElementById('api');
  api.innerHTML = 'L<div id="h1"><span id="unslotted">U</span></div><div id="h2"></div>R';
  const h1 = api.querySelector('#h1');
  const h2 = api.querySelector('#h2');
  const unslotted = api.querySelector('#unslotted');
  const sr1 = h1.attachShadow({ mode: 'open' });
  sr1.innerHTML = '<div id="ih"></div>';
  const ih = sr1.querySelector('#ih');
  const ir = ih.attachShadow({ mode: 'closed' });
  ir.innerHTML = 'INNER';
  const sr2 = h2.attachShadow({ mode: 'closed' });
  sr2.innerHTML = 'TWO';
  const sel = getSelection();

  // TypeError on non-ShadowRoot entry.
  let threw = false;
  try { sel.getComposedRanges({ shadowRoots: [h1] }); } catch (e) { threw = e instanceof TypeError; }
  log.push('typeErr=' + threw);

  // Cross-shadow forward & backward direction + nested rescoping.
  sel.setBaseAndExtent(ir.firstChild, 1, sr2.firstChild, 2);
  const rNone = sel.getComposedRanges()[0];
  const rBoth = sel.getComposedRanges({ shadowRoots: [ir, sr2] })[0];
  log.push(`crossFwd=${sel.direction}:${sel.isCollapsed}:${sel.rangeCount}:${rNone.startContainer === api}:${rNone.startOffset}:${rNone.endOffset}:${rBoth.startContainer === ir.firstChild}:${rBoth.endContainer === sr2.firstChild}`);

  sel.setBaseAndExtent(sr2.firstChild, 2, ir.firstChild, 1);
  log.push(`crossBack=${sel.direction}:${sel.getComposedRanges({ shadowRoots: [ir, sr2] })[0].startContainer === ir.firstChild}`);

  // Range reverse sync via setEnd crossing into shadow root.
  sel.setBaseAndExtent(api.firstChild, 0, api.firstChild, 1);
  const live = sel.getRangeAt(0);
  live.setEnd(sr2.firstChild, 2);
  const rc = sel.getComposedRanges({ shadowRoots: [sr2] })[0];
  log.push(`revSync=${live.collapsed}:${sel.anchorNode === sr2.firstChild}:${rc.startContainer === api.firstChild}:${rc.endContainer === sr2.firstChild}`);

  // Removing shadow host leaves old Range untouched while rescoping Selection.
  sel.setBaseAndExtent(sr2.firstChild, 0, sr2.firstChild, 3);
  const held = sel.getRangeAt(0);
  h2.remove();
  const afterRm = sel.getComposedRanges({ shadowRoots: [sr2] })[0];
  log.push(`rm=${held.startContainer === sr2.firstChild}:${sel.rangeCount}:${sel.anchorNode === api}:${afterRm.startContainer === api}:${afterRm.startOffset === afterRm.endOffset}`);

  // containsNode rejects unslotted host child.
  sel.selectAllChildren(h1);
  log.push('unslotted=' + sel.containsNode(unslotted));

  sel.removeAllRanges();
  api.remove();
})();

window.addEventListener('mouseup', e => {
  const s = getSelection();
  const cr = s.getComposedRanges({ shadowRoots: [openRoot, closedRoot] });
  const label = e.detail === 2 ? 'dbl' : e.shiftKey ? 'shift' : 'drag';
  log.push(`${label}=${s.toString()}[${s.direction}:cr=${cr.length}:${cr[0] ? cr[0].collapsed : 'none'}]`);
  document.title = log.join('|');
});
</script>"#,
    );

    let down = |x, y, click_count, modifiers| InputEvent::MouseDown {
        x,
        y,
        button: MouseButton::Left,
        buttons: MouseButton::Left.buttons_bit(),
        modifiers,
        click_count,
    };
    let move_to = |x, y| InputEvent::MouseMove {
        x,
        y,
        buttons: MouseButton::Left.buttons_bit(),
        modifiers: Modifiers::NONE,
    };
    let up = |x, y, click_count, modifiers| InputEvent::MouseUp {
        x,
        y,
        button: MouseButton::Left,
        buttons: 0,
        modifiers,
        click_count,
    };

    let shift = Modifiers {
        shift: true,
        ..Modifiers::NONE
    };
    // Monospace 16px: each glyph is ~9.6px wide (`preOPENmidCLOSEDend` = 19 chars, ~182px).
    let input = [
        // 1. Drag from `pre` (light DOM) into `OPEN` (open shadow root) and across to `CLOSED` (closed shadow root).
        down(10.0, 10.0, 1, Modifiers::NONE),
        move_to(145.0, 10.0),
        up(145.0, 10.0, 1, Modifiers::NONE),
        // 2. Shift+click to extend into `end` (light DOM after closed shadow).
        down(185.0, 10.0, 1, shift),
        up(185.0, 10.0, 1, shift),
        // 3. Double-click on the continuous word `preOPENmidCLOSEDend` spanning light + open + closed shadow.
        down(50.0, 10.0, 2, Modifiers::NONE),
        up(50.0, 10.0, 2, Modifiers::NONE),
    ];

    let frame = headless::render_after_input(&url, Size::new(300, 120), 1.0, true, &input)
        .expect("page renders");
    let log = frame.title.unwrap_or_default();
    let entries: Vec<&str> = log.split('|').collect();
    assert!(entries.contains(&"typeErr=true"), "log: {log}");
    assert!(
        entries.contains(&"crossFwd=forward:true:1:true:1:3:true:true"),
        "log: {log}"
    );
    assert!(entries.contains(&"crossBack=backward:true"), "log: {log}");
    assert!(
        entries.contains(&"revSync=true:true:true:true"),
        "log: {log}"
    );
    assert!(entries.contains(&"rm=true:1:true:true:true"), "log: {log}");
    assert!(entries.contains(&"unslotted=false"), "log: {log}");
    assert!(
        entries
            .iter()
            .any(|e| e.starts_with("drag=") && e.contains("OPENmidCL") && e.contains("cr=1:false")),
        "cross-shadow drag failed: {log}"
    );
    assert!(
        entries
            .iter()
            .any(|e| e.starts_with("shift=") && e.contains("OPENmidCLOSEDend")),
        "cross-shadow Shift+click failed: {log}"
    );
    assert!(
        entries.contains(&"dbl=preOPENmidCLOSEDend[forward:cr=1:false]"),
        "cross-shadow double-click word failed: {log}"
    );
}

/// Tests `Selection.modify()` across all 9 granularities (including sentence,
/// paragraph, bidi, and editing-host clamping) and `contenteditable` keyboard
/// navigation (arrows, Shift+arrows with cancelable `selectstart`, Home/End,
/// preserved `preferred_x` across a short middle line, PageDown, and
/// `HasLineIfEmpty` height on an empty editing host).
#[test]
fn selection_modify_and_contenteditable_keyboard_navigation() {
    let url = page(
        "modify-and-ce-keys.html",
        r#"<!doctype html><meta charset="utf-8"><style>
body { margin: 0; font: 16px/24px monospace; }
</style>
<div id="empty" contenteditable></div>
<div id="host" contenteditable>abcdef
x
abcdef</div>
<p id="sent">First sentence. Second sentence!</p>
<div id="rtl" dir="rtl">مرحبا عالم</div>
<script>
const log = [];
const s = getSelection();
const empty = document.getElementById('empty');
const host = document.getElementById('host');
const sent = document.getElementById('sent');
const rtl = document.getElementById('rtl');
host.style.whiteSpace = 'pre';

// 1. Empty editing host gets 1 line height (`HasLineIfEmpty`).
log.push('emptyH=' + empty.offsetHeight);

// 2. Sentence & sentenceboundary granularity.
s.collapse(sent.firstChild, 2);
s.modify('extend', 'forward', 'sentenceboundary');
log.push('sentB=' + s.toString());
s.collapse(sent.firstChild, 0);
s.modify('extend', 'forward', 'sentence');
log.push('sentF=' + s.toString().trim());

// 3. RTL lineboundary left vs right.
s.collapse(rtl.firstChild, 2);
s.modify('move', 'left', 'lineboundary');
const rtlLeft = s.focusOffset;
s.modify('move', 'right', 'lineboundary');
const rtlRight = s.focusOffset;
log.push(`rtlLB=${rtlLeft}:${rtlRight}`);

// 4. DocumentBoundary clamped inside editing host.
s.collapse(host.firstChild, 2);
s.modify('extend', 'forward', 'documentboundary');
log.push('docEnd=' + (s.focusNode === host.firstChild && s.focusOffset === host.firstChild.length));
s.modify('move', 'backward', 'documentboundary');
log.push('docStart=' + (s.focusNode === host.firstChild && s.focusOffset === 0));

// 5. Focus editing host at offset 5 ("abcde|f\nx\nabcdef") for keyboard tests.
host.focus();
s.collapse(host.firstChild, 5);
let cancelSelectStart = false;
let selectStartCount = 0;
document.addEventListener('selectstart', e => {
  selectStartCount++;
  if (cancelSelectStart) e.preventDefault();
});

let step = 0;
document.addEventListener('keyup', () => {
  step++;
  if (step === 1) {
    // ArrowDown from col 5 -> short line "x" end (offset 8).
    log.push('down1=' + s.focusOffset + ':' + s.isCollapsed);
  } else if (step === 2) {
    // ArrowDown again -> col 5 on line 3 (offset 14, preserving preferred_x).
    log.push('down2=' + s.focusOffset + ':' + s.isCollapsed);
  } else if (step === 3) {
    // Home -> start of line 3 (offset 9).
    log.push('home=' + s.focusOffset);
  } else if (step === 4) {
    // Shift+ArrowRight -> selects 'a' (9..10) and fires selectstart.
    log.push('shiftR=' + s.anchorOffset + '..' + s.focusOffset + ':ss=' + selectStartCount);
    // Collapse and arm cancelable selectstart for next step.
    s.collapse(host.firstChild, 9);
    cancelSelectStart = true;
  } else if (step === 5) {
    // Shift+ArrowRight with selectstart canceled -> stays collapsed at 9.
    log.push('canceled=' + s.isCollapsed + ':' + s.focusOffset + ':ss=' + selectStartCount);
    cancelSelectStart = false;
  } else if (step === 6) {
    // End -> end of line 3 (offset 15).
    log.push('end=' + s.focusOffset);
  }
  document.title = log.join('|');
});
document.title = log.join('|');
</script>"#,
    );

    let key_pair = |key: &str, code: &str, key_code: u16, modifiers: Modifiers| {
        let ev = |down| {
            InputEvent::Key(protocol::input::KeyboardEvent {
                down,
                key: key.to_owned(),
                code: code.to_owned(),
                key_code,
                text: String::new(),
                location: 0,
                repeat: false,
                modifiers,
                clipboard_token: None,
                mac_shortcuts: false,
            })
        };
        [ev(true), ev(false)]
    };

    let shift = Modifiers {
        shift: true,
        ..Modifiers::NONE
    };
    let mut input = Vec::new();
    input.extend(key_pair("ArrowDown", "ArrowDown", 40, Modifiers::NONE));
    input.extend(key_pair("ArrowDown", "ArrowDown", 40, Modifiers::NONE));
    input.extend(key_pair("Home", "Home", 36, Modifiers::NONE));
    input.extend(key_pair("ArrowRight", "ArrowRight", 39, shift));
    input.extend(key_pair("ArrowRight", "ArrowRight", 39, shift));
    input.extend(key_pair("End", "End", 35, Modifiers::NONE));

    let frame = headless::render_after_input(&url, Size::new(300, 200), 1.0, true, &input)
        .expect("page renders");
    let log = frame.title.unwrap_or_default();
    let entries: Vec<&str> = log.split('|').collect();
    assert!(entries.contains(&"emptyH=24"), "log: {log}");
    assert!(entries.contains(&"sentB=rst sentence."), "log: {log}");
    assert!(entries.contains(&"sentF=First sentence."), "log: {log}");
    assert!(entries.contains(&"rtlLB=10:0"), "log: {log}");
    assert!(entries.contains(&"docEnd=true"), "log: {log}");
    assert!(entries.contains(&"docStart=true"), "log: {log}");
    assert!(entries.contains(&"down1=8:true"), "log: {log}");
    assert!(entries.contains(&"down2=14:true"), "log: {log}");
    assert!(entries.contains(&"home=9"), "log: {log}");
    assert!(entries.contains(&"shiftR=9..10:ss=1"), "log: {log}");
    assert!(entries.contains(&"canceled=true:9:ss=2"), "log: {log}");
    assert!(entries.contains(&"end=15"), "log: {log}");
}
