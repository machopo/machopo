//! `<details>` in a whole browser: its content's style from script
//! (`::details-content`), whose shadow tree waits for style.

use std::path::PathBuf;

use gfx::Size;
use protocol::input::InputEvent;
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
