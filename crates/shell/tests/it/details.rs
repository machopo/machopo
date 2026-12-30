//! `<details>` in a whole browser: its content's style from script
//! (`::details-content`), whose shadow tree waits for style.

use std::path::PathBuf;
use std::time::Duration;

use gfx::Size;
use protocol::input::{InputEvent, KeyboardEvent, Modifiers, MouseButton};
use shell::headless::{self, Frame};

/// A page with `html` in this test's scratch directory; its `file:` URL.
fn page(name: &str, html: &str) -> String {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("shell-details");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join(name);
    std::fs::write(&path, html).unwrap();
    net::file_url(&path).expect("an absolute path")
}

fn after(url: &str, input: &[InputEvent]) -> Frame {
    headless::render_after_input(url, Size::new(200, 200), 1.0, true, input)
        .expect("the page renders")
}

/// The left button down and up at `x`, `y`, the `count`th click of a series.
fn click(x: f32, y: f32, count: u32) -> [InputEvent; 2] {
    [
        InputEvent::MouseDown {
            x,
            y,
            button: MouseButton::Left,
            buttons: MouseButton::Left.buttons_bit(),
            modifiers: Modifiers::NONE,
            click_count: count,
        },
        InputEvent::MouseUp {
            x,
            y,
            button: MouseButton::Left,
            buttons: 0,
            modifiers: Modifiers::NONE,
            click_count: count,
        },
    ]
}

#[test]
fn its_contents_style_from_script() {
    let url = page(
        "style.html",
        "<!DOCTYPE html><style>.d::details-content { color: rgb(1, 2, 3) }</style><body><script>
         const d = document.createElement('details');
         d.className = 'd';
         d.style.color = 'rgb(9, 9, 9)';
         document.body.append(d);
         const style = getComputedStyle(d, '::details-content');
         document.title = [style.color, style.display, getComputedStyle(d).color].join(' ');
         </script>",
    );
    assert_eq!(
        after(&url, &[]).title.as_deref(),
        Some("rgb(1, 2, 3) block rgb(9, 9, 9)")
    );
}

/// The content of a closed `<details>` is in contents that are skipped: not
/// found by a point, focused, given as text or selected; it has a rect. Open,
/// all of it is. (Chrome 160's answers, but for `rect`: it lays none out.)
#[test]
fn closed_content() {
    let url = page(
        "closed.html",
        r#"<!DOCTYPE html>
<style>html, body { margin: 0 } #d { width: 100px; height: 100px }</style>
<details id="d"><summary id="s">sum</summary><div><a id="a" href="x">text</a></div></details>
<div>after</div>
<script>
onload = () => {
  const $ = id => document.getElementById(id);
  const selection = getSelection();
  const look = () => {
    const rect = $('a').getBoundingClientRect();
    $('s').focus();
    $('a').focus();
    selection.selectAllChildren(document.body);
    return [
      document.elementFromPoint(rect.x + 5, rect.y + 5)?.id, document.activeElement.id,
      $('d').innerText, $('a').innerText, selection.toString().trim(),
      $('a').checkVisibility(), $('s').checkVisibility(), rect.width > 0,
    ].map(value => JSON.stringify(value)).join(' ');
  };
  const log = [look()];
  $('d').open = true;
  log.push(look());
  $('d').open = false;
  log.push(look());
  testRunner.reportHarnessResults(log.join('\n'));
};
</script>"#,
    );
    let closed = r#""d" "s" "sum" "" "sum\nafter" false true true"#;
    let open = r#""a" "a" "sum\ntext" "text" "sum\ntext\nafter" true true true"#;
    let report = headless::run_testharness(&url, Duration::from_secs(30), Default::default())
        .expect("the page reports");
    assert_eq!(report, format!("{closed}\n{open}\n{closed}"));
}

/// The focus leaves what is in contents that are skipped at the next frame,
/// as it leaves an element without a box, and Tab goes over them: the
/// controls of a video that skips them too.
#[test]
fn the_focus_and_skipped_contents() {
    let url = page(
        "focus.html",
        r#"<!DOCTYPE html>
<details id="d" open><summary id="s">s</summary><a id="a" href="x">a</a></details>
<video id="v" controls style="content-visibility: hidden; width: 300px; height: 150px"></video>
<p style="content-visibility: hidden"><a id="b" href="x">b</a></p><a id="c" href="x">c</a>
<script>
const log = [];
for (const element of document.querySelectorAll('[id]'))
  element.addEventListener('focus', () => log.push(element.id));
onload = () => {
  const $ = id => document.getElementById(id);
  $('a').focus();
  $('d').open = false;
  $('a').addEventListener('blur', () => {
    log.push('blur');
    $('s').focus();
    document.onkeyup = () => document.title = log.join(' ');
  });
};
</script>"#,
    );
    let tab = |down| {
        InputEvent::Key(KeyboardEvent {
            down,
            key: "Tab".to_owned(),
            code: "Tab".to_owned(),
            key_code: 9,
            text: String::new(),
            location: 0,
            repeat: false,
            modifiers: Modifiers::NONE,
            clipboard_token: None,
            mac_shortcuts: cfg!(target_os = "macos"),
        })
    };
    let input: Vec<_> = (0..4).map(|i| tab(i % 2 == 0)).collect();
    assert_eq!(after(&url, &input).title.as_deref(), Some("a blur s v c"));
}

/// Words go on over an atomic inline that skips its contents, whatever is in
/// it, as Chrome's do.
#[test]
fn a_double_click_beside_skipped_contents() {
    let url = page(
        "words.html",
        r#"<!DOCTYPE html>
<style>html, body, p { margin: 0; font: 20px/50px monospace } .s { content-visibility: hidden }</style>
<p>foo<span class="s" style="display: inline-block">x y</span>bar</p>
<script>
document.addEventListener('dblclick', () => {
  document.title = getSelection().toString();
});
</script>"#,
    );
    let input: Vec<_> = [1, 2]
        .into_iter()
        .flat_map(|count| click(5.0, 20.0, count))
        .collect();
    assert_eq!(after(&url, &input).title.as_deref(), Some("foobar"));
}
