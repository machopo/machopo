//! A page's `<video>`, from its file on a server to the device and to Viz: what is seen
//! and what is heard come together.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use audio::{AudioDevice, AudioManager, StereoFrame};
use browser::{AudioService, RendererLauncher};
use ipc::TimeTicks;
use net::test_server::Route;
use protocol::viz::{CompositorFrameSinkMsg, SharedImageFormat};

use crate::dom_storage::titles_until;
use crate::navigation::{SCRIPT_ENGINES, in_memory, server, tab_shown_to, tab_with_renderer_flags};
use crate::renderer_process::launching;

/// 3 s of black and silence, but for a white picture and the beginning of a beep each
/// at 0.52 s and every 0.68 s from there: four of them.
const FLASH_AND_BEEP: [(&str, &str, &[u8]); 2] = [
    (
        "/mp4",
        "video/mp4",
        include_bytes!("../../../media/tests/data/flash-and-beep.mp4"),
    ),
    (
        "/webm",
        "video/webm",
        include_bytes!("../../../media/tests/data/flash-and-beep.webm"),
    ),
];
const RATE: u32 = 48_000;

/// When each beep is heard.
type Beeps = Arc<Mutex<Vec<TimeTicks>>>;

/// Opens devices that nobody hears but the test.
struct Listening(audio::FakeAudioManager<fn(&[StereoFrame])>, Beeps);

struct ListenedTo {
    device: Box<dyn AudioDevice>,
    /// How many frames of silence came last.
    silent: usize,
    beeps: Beeps,
}

impl AudioManager for Listening {
    fn open_output(&mut self, now: TimeTicks) -> Option<Box<dyn AudioDevice>> {
        Some(Box::new(ListenedTo {
            device: self.0.open_output(now)?,
            silent: usize::MAX,
            beeps: self.1.clone(),
        }))
    }
}

impl AudioDevice for ListenedTo {
    fn sample_rate(&self) -> u32 {
        self.device.sample_rate()
    }

    fn is_lost(&self, now: TimeTicks) -> bool {
        self.device.is_lost(now)
    }

    fn room(&mut self, now: TimeTicks) -> usize {
        self.device.room(now)
    }

    fn next_heard(&self) -> TimeTicks {
        self.device.next_heard()
    }

    fn write(&mut self, frames: &[StereoFrame]) {
        let first = self.next_heard();
        for (at, [left, _]) in frames.iter().enumerate() {
            if left.abs() < 0.1 {
                self.silent = self.silent.saturating_add(1);
                continue;
            }
            // Longer than a wave of the beep goes through 0 for.
            if std::mem::take(&mut self.silent) > RATE as usize / 10 {
                let after = Duration::from_secs(at as u64) / RATE;
                self.beeps
                    .lock()
                    .unwrap()
                    .push(first.checked_add(after).unwrap());
            }
        }
        self.device.write(frames);
    }
}

/// When Viz shows the white pictures, by image: as it was told last before that came.
#[derive(Default)]
struct Flashes {
    white: BTreeMap<u64, Option<TimeTicks>>,
}

impl Flashes {
    fn see(&mut self, msg: CompositorFrameSinkMsg) {
        match msg {
            CompositorFrameSinkMsg::CreateSharedImage {
                mailbox,
                format: SharedImageFormat::I420(layout),
                pixels,
                ..
            } => {
                let pixels = protocol::SharedBuffer::from(pixels);
                let mut first = [0];
                assert!(pixels.copy_to(layout.y.offset as usize, &mut first));
                if first[0] > 128 {
                    self.white.insert(mailbox.0, None);
                }
            }
            CompositorFrameSinkMsg::SetVideoFrames { frames, .. } => {
                let now = TimeTicks::now();
                for frame in frames.iter() {
                    if let Some(at) = self.white.get_mut(&frame.image.0)
                        && at.is_none_or(|at| at > now)
                    {
                        *at = Some(frame.show_at);
                    }
                }
            }
            _ => {}
        }
    }
}

/// Whichever process the page is in, and of whichever kind the file is.
#[test]
fn a_flash_is_seen_as_its_beep_is_heard() {
    const PAGE: &str = r"<!DOCTYPE html><video></video><script>
const v = document.querySelector('video');
v.src = location.search.slice(1);
v.onended = () => document.title = '[]';
v.play();
</script>";
    let mut routes = vec![("/", Route::ok("text/html", PAGE))];
    routes.extend(FLASH_AND_BEEP.map(|(path, of_type, file)| (path, Route::ok(of_type, file))));
    let server = server(&routes);
    std::thread::scope(|scope| {
        for (launcher, (path, ..)) in [
            RendererLauncher::InProcess(SCRIPT_ENGINES),
            launching("a renderer"),
        ]
        .into_iter()
        .flat_map(|launcher| FLASH_AND_BEEP.map(|file| (launcher.clone(), file)))
        {
            let server = &server;
            scope.spawn(move || {
                let beeps = Beeps::default();
                let nobody: fn(&[StereoFrame]) = |_| {};
                let manager = audio::FakeAudioManager::new(RATE, nobody);
                let manager = Listening(manager, beeps.clone());
                let partition = in_memory().with_audio(AudioService::new(Box::new(manager)));
                let flags = browser::RendererFlags {
                    autoplay_without_gesture: true,
                    ..crate::window_open::flags(false)
                };
                let flashes = Arc::new(Mutex::new(Flashes::default()));
                let sees = flashes.clone();
                let (mut web_contents, host_rx) = tab_shown_to(
                    tab_with_renderer_flags(launcher, flags, partition),
                    move |msg| sees.lock().unwrap().see(msg),
                );
                web_contents.navigate(server.url(&format!("/?{path}")));
                titles_until(&mut web_contents, &host_rx, |title| title == "[]");
                web_contents.shutdown();
                let beeps = std::mem::take(&mut *beeps.lock().unwrap());
                let flashes = std::mem::take(&mut flashes.lock().unwrap().white);
                let flashes: Vec<_> = flashes.into_values().flatten().collect();
                assert_eq!((beeps.len(), flashes.len()), (4, 4), "{path}");
                let apart: Vec<_> = std::iter::zip(&beeps, &flashes)
                    .map(|(beep, flash)| {
                        flash.saturating_since(*beep) + beep.saturating_since(*flash)
                    })
                    .collect();
                // Not when either came, which a busy machine makes later, but when
                // they were to: they differ by where in its first wave a beep is one.
                assert!(
                    apart.iter().all(|apart| *apart < Duration::from_millis(1)),
                    "{path}: {apart:?}"
                );
            });
        }
    });
}
