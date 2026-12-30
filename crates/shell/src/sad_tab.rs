//! The sad tab (Chromium's `SadTabView`): what a web view shows once its
//! renderer has gone, drawn by the browser, with a button that loads the
//! page again in a new renderer. It knows where the button is; what the
//! button does is the view's. Its text is laid out with the fonts the browser
//! UI's tree lends.

use std::f32::consts::PI;

use compositor_paint::{DisplayItemList, PaintFlags, PaintOp};
use gfx::{Color, PointF, RRectF, RectF, SizeF};
use l10n::UiStrings;
use ui::{LabelStyle, TextContexts, TextLine};

/// Why a renderer has gone, as far as the sad tab tells them apart.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reason {
    Crashed,
    /// Its process couldn't enter the operating system's sandbox and
    /// didn't start: another renderer wouldn't either.
    NoSandbox,
    /// Its process ended before it ran any of its own code, at loading
    /// what it is made of (Windows): something other than the system's
    /// may have been put in its way.
    NotLoaded,
    /// It asked for more memory than its sandbox lets it have (Chromium's
    /// out-of-memory sad tab): reloading may run out again.
    OutOfMemory,
}

/// What Windows ends a process with when a DLL it needs isn't found,
/// isn't signed as the process requires, or fails as it starts
/// (`STATUS_DLL_NOT_FOUND`, `STATUS_INVALID_IMAGE_HASH`,
/// `STATUS_DLL_INIT_FAILED`), as exit codes.
const NOT_LOADED: [u32; 3] = [0xC000_0135, 0xC000_0428, 0xC000_0142];

impl Reason {
    /// From how the renderer's process ended, if it has.
    pub fn of(exit: Option<browser::ChildProcessTerminationInfo>) -> Self {
        match exit {
            Some(exit) if exit.out_of_memory => Self::OutOfMemory,
            _ => Self::of_exit(
                exit.and_then(|exit| exit.status)
                    .and_then(|status| status.code()),
            ),
        }
    }

    /// From what the renderer's process exited with, if it has.
    pub fn of_exit(code: Option<i32>) -> Self {
        if code == Some(i32::from(crate::renderer_sandbox::NO_SANDBOX_EXIT)) {
            Self::NoSandbox
        } else if code == Some(i32::from(dom_js::OUT_OF_MEMORY_EXIT)) {
            Self::OutOfMemory
        } else if code.is_some_and(|code| NOT_LOADED.contains(&code.cast_unsigned())) {
            Self::NotLoaded
        } else {
            Self::Crashed
        }
    }

    fn title(self, strings: &mut UiStrings) -> String {
        match self {
            Self::Crashed => strings.crashed_title(),
            Self::NoSandbox | Self::NotLoaded => strings.not_shown_title(),
            Self::OutOfMemory => strings.out_of_memory_title(),
        }
    }

    fn message(self, strings: &mut UiStrings) -> String {
        match self {
            Self::Crashed => strings.crashed_text(),
            Self::NoSandbox => strings.no_sandbox_text(),
            Self::NotLoaded => strings.not_loaded_text(),
            Self::OutOfMemory => strings.out_of_memory_text(),
        }
    }
}

/// Where the content starts: a column at most this wide, centered, a
/// quarter of the way down.
const COLUMN: f32 = 400.0;
const MARGIN: f32 = 24.0;
const ICON: f32 = 48.0;
const TITLE_SIZE: f32 = 20.0;
const MESSAGE_SIZE: f32 = 14.0;
/// From one line of a text to the next, of its size.
const LINE_HEIGHT: f32 = 1.4;
const BUTTON_HEIGHT: f32 = 32.0;
const BUTTON_MIN_WIDTH: f32 = 88.0;
/// Between the button's text and its edge.
const BUTTON_PADDING: f32 = 16.0;

pub const BACKGROUND: Color = Color::rgb(248, 249, 250);
const TEXT: Color = Color::rgb(32, 33, 36);
const SECONDARY: Color = Color::rgb(95, 99, 104);
const BUTTON_COLOR: Color = Color::rgb(26, 115, 232);

/// A text over as many lines as it takes, and where they start.
struct Lines {
    lines: Vec<TextLine>,
    size: f32,
    top: f32,
}

impl Lines {
    fn new(text: &mut TextContexts, words: &str, size: f32, top: f32, width: f32) -> Self {
        Self {
            lines: text.lines(words, LabelStyle::new(size), width),
            size,
            top,
        }
    }

    /// The top of each.
    fn tops(&self) -> impl Iterator<Item = f32> {
        let height = (self.size * LINE_HEIGHT).round();
        std::iter::successors(Some(self.top), move |top| Some(top + height)).take(self.lines.len())
    }

    /// Under the last.
    fn bottom(&self) -> f32 {
        self.tops().last().unwrap_or(self.top) + self.size
    }

    fn paint(&self, list: &mut DisplayItemList, left: f32, color: Color) {
        for (line, top) in self.lines.iter().zip(self.tops()) {
            ui::text::paint_glyphs(list, line, PointF::new(left, top), color);
        }
    }
}

/// A sad tab laid out in its web view.
pub struct SadTabLayout {
    /// The web view's, CSS px.
    size: SizeF,
    icon: RectF,
    title: Lines,
    message: Lines,
    reload: TextLine,
    reload_rect: RectF,
}

impl SadTabLayout {
    /// For a web view `size` CSS px whose renderer has gone for `reason`.
    pub fn new(
        text: &mut TextContexts,
        strings: &mut UiStrings,
        size: SizeF,
        reason: Reason,
    ) -> Self {
        let left = ((size.width - COLUMN) / 2.0).max(MARGIN);
        let top = (size.height / 4.0).max(MARGIN);
        let width = (size.width - 2.0 * left).max(0.0);
        let icon = RectF::new(left, top, ICON, ICON);
        let title = reason.title(strings);
        let title = Lines::new(text, &title, TITLE_SIZE, icon.bottom() + 16.0, width);
        let message = reason.message(strings);
        let message_top = title.bottom() + 16.0;
        let message = Lines::new(text, &message, MESSAGE_SIZE, message_top, width);
        let reload = text.label(&strings.reload(), MESSAGE_SIZE);
        let button_width = (reload.width().ceil() + 2.0 * BUTTON_PADDING).max(BUTTON_MIN_WIDTH);
        let reload_rect = RectF::new(left, message.bottom() + 28.0, button_width, BUTTON_HEIGHT);
        Self {
            size,
            icon,
            title,
            message,
            reload,
            reload_rect,
        }
    }

    /// The reload button, CSS px of the web view.
    pub fn reload_rect(&self) -> RectF {
        self.reload_rect
    }

    pub fn paint(&self) -> DisplayItemList {
        let mut list = DisplayItemList::new();
        list.push_op(PaintOp::DrawRect {
            rect: RectF::from_size(self.size),
            flags: PaintFlags::fill(BACKGROUND),
        });
        let icon = self.icon;
        list.push_op(PaintOp::DrawPath {
            path: gfx::Path::polygons(sad_face(PointF::new(
                icon.x + icon.width / 2.0,
                icon.y + icon.height / 2.0,
            ))),
            flags: PaintFlags::fill(SECONDARY),
        });
        self.title.paint(&mut list, icon.x, TEXT);
        self.message.paint(&mut list, icon.x, SECONDARY);
        let button = self.reload_rect;
        list.push_op(PaintOp::DrawRRect {
            rrect: RRectF::uniform(button, 4.0),
            flags: PaintFlags::fill(BUTTON_COLOR),
        });
        let at = PointF::new(
            button.x + ((button.width - self.reload.width()) / 2.0).round(),
            button.y + ((button.height - self.reload.height()) / 2.0).round(),
        );
        ui::text::paint_glyphs(&mut list, &self.reload, at, Color::WHITE);
        list.finalize();
        list
    }
}

/// What the user does to a sad tab.
#[derive(Default)]
pub struct SadTab {
    /// The primary button went down on the reload button: going up on it
    /// too reloads.
    pressed: bool,
}

impl SadTab {
    /// The primary button went down at `point`, CSS px of the web view.
    pub fn mouse_down(&mut self, point: PointF, layout: &SadTabLayout) {
        self.pressed = layout.reload_rect.contains(point);
    }

    /// The primary button went up at `point`: whether that pressed the
    /// reload button, down and up on it.
    pub fn mouse_up(&mut self, point: PointF, layout: &SadTabLayout) -> bool {
        std::mem::take(&mut self.pressed) && layout.reload_rect.contains(point)
    }
}

/// A frowning face around `c`, as filled polygons: a ring, two eyes and a
/// mouth curving down.
fn sad_face(c: PointF) -> Vec<Vec<PointF>> {
    let arc = |radius: f32, width: f32, start: f32, sweep: f32, center: PointF| {
        let steps = 32;
        let at = |r: f32, i: usize| {
            let a = start + sweep * i as f32 / steps as f32;
            PointF::new(center.x + r * a.cos(), center.y + r * a.sin())
        };
        let mut band: Vec<PointF> = (0..=steps).map(|i| at(radius + width / 2.0, i)).collect();
        band.extend((0..=steps).rev().map(|i| at(radius - width / 2.0, i)));
        band
    };
    let eye = |dx: f32| {
        let (x, y) = (c.x + dx, c.y - 6.0);
        vec![
            PointF::new(x - 2.5, y - 2.5),
            PointF::new(x + 2.5, y - 2.5),
            PointF::new(x + 2.5, y + 2.5),
            PointF::new(x - 2.5, y + 2.5),
        ]
    };
    // The mouth: the top of a circle below the face's center.
    let mouth = arc(10.0, 3.0, PI * 1.2, PI * 0.6, PointF::new(c.x, c.y + 14.0));
    vec![arc(22.0, 3.0, 0.0, 2.0 * PI, c), eye(-8.0), eye(8.0), mouth]
}

#[cfg(test)]
mod tests {
    use super::*;

    const SIZE: SizeF = SizeF::new(800.0, 600.0);
    const REASONS: [Reason; 4] = [
        Reason::Crashed,
        Reason::NoSandbox,
        Reason::NotLoaded,
        Reason::OutOfMemory,
    ];

    fn strings(locale: &str) -> UiStrings {
        UiStrings::new(&locale.parse().unwrap())
    }

    /// In English.
    fn layout(size: SizeF, reason: Reason) -> SadTabLayout {
        let mut text = TextContexts::new(true);
        SadTabLayout::new(&mut text, &mut strings("en-US"), size, reason)
    }

    fn painted(reason: Reason) -> String {
        format!("{:?}", layout(SIZE, reason).paint().ops())
    }

    fn center(rect: RectF) -> PointF {
        PointF::new(rect.x + rect.width / 2.0, rect.y + rect.height / 2.0)
    }

    #[test]
    fn the_content_is_a_centered_column_a_quarter_down() {
        let wide = layout(SIZE, Reason::Crashed);
        assert_eq!(wide.icon, RectF::new(200.0, 150.0, ICON, ICON));
        assert_eq!((wide.title.lines.len(), wide.message.lines.len()), (1, 1));
        assert_eq!(wide.title.top, 214.0);
        assert_eq!(wide.message.top, 250.0);
        assert_eq!(wide.reload_rect(), RectF::new(200.0, 292.0, 88.0, 32.0));
        // Narrow or short: the margins.
        let small = layout(SizeF::new(300.0, 40.0), Reason::Crashed);
        assert_eq!(small.icon, RectF::new(MARGIN, MARGIN, ICON, ICON));
    }

    #[test]
    fn long_words_take_more_lines_and_the_button_is_under_them() {
        for locale in l10n::LOCALES_WITH_STRINGS.iter().chain(&["en-XA"]) {
            for (size, reason) in REASONS
                .iter()
                .flat_map(|&reason| [SIZE, SizeF::new(250.0, 600.0)].map(|size| (size, reason)))
            {
                let mut text = TextContexts::new(true);
                let layout = SadTabLayout::new(&mut text, &mut strings(locale), size, reason);
                let what = format!("{locale} {reason:?} {size:?}");
                let right = size.width - layout.icon.x;
                for lines in [&layout.title, &layout.message] {
                    for line in &lines.lines {
                        assert!(layout.icon.x + line.width() <= right, "{what}");
                    }
                }
                assert!(layout.title.bottom() < layout.message.top, "{what}");
                let button = layout.reload_rect();
                assert!(layout.message.bottom() < button.y, "{what}");
                assert!(
                    layout.reload.width() + 2.0 * BUTTON_PADDING <= button.width,
                    "{what}"
                );
            }
        }
        let long = layout(SIZE, Reason::NotLoaded);
        assert_eq!(long.message.lines.len(), 2);
        // The second line is under the first.
        let tops: Vec<f32> = long.message.tops().collect();
        assert_eq!(tops, [250.0, 270.0]);
        assert_eq!(long.reload_rect().y, 312.0);
    }

    #[test]
    fn a_renderer_that_couldnt_enter_its_sandbox_is_told_apart_from_a_crash() {
        let no_sandbox = i32::from(crate::renderer_sandbox::NO_SANDBOX_EXIT);
        assert_eq!(Reason::of_exit(Some(no_sandbox)), Reason::NoSandbox);
        // Still running, killed by a signal, or exited otherwise.
        assert_eq!(Reason::of_exit(None), Reason::Crashed);
        assert_eq!(Reason::of_exit(Some(4)), Reason::Crashed);
        let mut english = strings("en-US");
        assert_ne!(
            Reason::NoSandbox.title(&mut english),
            Reason::Crashed.title(&mut english)
        );
        let message = Reason::NoSandbox.message(&mut english);
        assert!(message.contains("sandbox"), "{message}");
        // A process Windows ended at loading its DLLs.
        for status in [0xC000_0135_u32, 0xC000_0428, 0xC000_0142] {
            assert_eq!(
                Reason::of_exit(Some(status.cast_signed())),
                Reason::NotLoaded,
                "{status:#x}"
            );
        }
        // One that crashed is no such thing (a fast fail).
        assert_eq!(
            Reason::of_exit(Some(0xC000_0409_u32.cast_signed())),
            Reason::Crashed
        );
        // The option is written as it is typed, in every language.
        for locale in l10n::LOCALES_WITH_STRINGS {
            let message = Reason::NotLoaded.message(&mut strings(locale));
            let option = crate::renderer_sandbox::ALLOW_THIRD_PARTY_MODULES_SWITCH;
            assert!(message.contains(option), "{locale}: {message}");
        }
        // Each paints its own words: other glyphs.
        assert_ne!(painted(Reason::NoSandbox), painted(Reason::Crashed));
    }

    /// A process's status as having exited with `code`.
    fn exited_with(code: u32) -> std::process::ExitStatus {
        #[cfg(windows)]
        {
            use std::os::windows::process::ExitStatusExt as _;
            std::process::ExitStatus::from_raw(code)
        }
        #[cfg(unix)]
        {
            use std::os::unix::process::ExitStatusExt as _;
            // A wait status: the code is its second byte.
            let code = i32::try_from(code).unwrap().checked_mul(256).unwrap();
            std::process::ExitStatus::from_raw(code)
        }
    }

    #[test]
    fn a_renderer_that_ran_out_of_memory_is_told_apart_whatever_it_exited_with() {
        let ended = |code: Option<u32>, out_of_memory| {
            Reason::of(Some(browser::ChildProcessTerminationInfo {
                status: code.map(exited_with),
                out_of_memory,
                ..Default::default()
            }))
        };
        // Crashed, killed, or exited of what an allocation that failed
        // does (on Windows: a stack that couldn't grow, Rust's abort).
        let mut codes = vec![Some(1), Some(4), None];
        if cfg!(windows) {
            codes.extend([Some(0xC000_00FD), Some(0xC000_0409)]);
        }
        for &code in &codes {
            assert_eq!(ended(code, true), Reason::OutOfMemory, "{code:?}");
            assert_eq!(ended(code, false), Reason::Crashed, "{code:?}");
        }
        let no_sandbox = u32::from(crate::renderer_sandbox::NO_SANDBOX_EXIT);
        assert_eq!(ended(Some(no_sandbox), false), Reason::NoSandbox);
        // One whose V8 ran out says so by its exit code, sandbox or none.
        let v8_ran_out = u32::from(dom_js::OUT_OF_MEMORY_EXIT);
        assert_eq!(ended(Some(v8_ran_out), false), Reason::OutOfMemory);
        assert_eq!(ended(Some(v8_ran_out), true), Reason::OutOfMemory);
        assert_eq!(Reason::of(None), Reason::Crashed);
        let message = Reason::OutOfMemory.message(&mut strings("en-US"));
        assert!(message.contains("memory"), "{message}");
        assert_ne!(painted(Reason::OutOfMemory), painted(Reason::Crashed));
    }

    #[test]
    fn the_button_reloads_on_down_and_up_on_it() {
        let mut sad = SadTab::default();
        let layout = layout(SIZE, Reason::Crashed);
        let button = center(layout.reload_rect());
        let elsewhere = PointF::new(10.0, 10.0);
        sad.mouse_down(button, &layout);
        assert!(sad.mouse_up(button, &layout));
        assert!(!sad.mouse_up(button, &layout), "once");
        sad.mouse_down(button, &layout);
        assert!(!sad.mouse_up(elsewhere, &layout), "moved off");
        sad.mouse_down(elsewhere, &layout);
        assert!(!sad.mouse_up(button, &layout), "not down on it");
    }

    #[test]
    fn it_paints_the_page_the_face_the_words_and_the_button() {
        let layout = layout(SIZE, Reason::Crashed);
        let list = layout.paint();
        let ops = list.ops();
        assert!(matches!(
            ops.first(),
            Some(PaintOp::DrawRect { rect, flags }) if *rect == RectF::from_size(SIZE) && flags.color == BACKGROUND
        ));
        let glyph_runs = ops
            .iter()
            .filter(|op| matches!(op, PaintOp::DrawGlyphs { .. }))
            .count();
        assert!(glyph_runs >= 3, "the title, the message and the button's");
        let button = layout.reload_rect();
        assert!(ops.iter().any(|op| matches!(
            op,
            PaintOp::DrawRRect { rrect, flags } if rrect.rect == button && flags.color == BUTTON_COLOR
        )));
        assert!(ops.iter().any(|op| matches!(op, PaintOp::DrawPath { .. })));
    }
}
