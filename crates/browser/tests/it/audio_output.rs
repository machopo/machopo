//! The sound of a renderer in a process of its own: what it has the browser
//! play is heard, and what no renderer sends ends it. The renderer is this
//! test binary started again (`renderer_process::child`), with the real
//! `AudioOutput` and nothing else of a renderer's: no page has it play yet.

use std::sync::Arc;
use std::sync::mpsc;

use browser::{AudioService, BadMessageReason};
use ipc::core::frame::BadMessage;
use ipc::endpoint::{self, Handler, IoLoop, Received};
use ipc::platform::Channel;
use media::{AudioEvent, AudioSink, AudioSource, Rendered};
use protocol::BoundedBigBuffer;
use protocol::audio::{AudioFormat, AudioHostRequest, AudioStreamId, StopReason};
use protocol::control_channel::{BrowserSender, ChannelLink, config, to_browser, to_renderer};
use protocol::renderer::{RendererHostMsg, RendererMsg, Routed};
use renderer::AudioOutput;

use crate::navigation::{TIMEOUT, in_memory, tab_launched};
use crate::renderer_process::{bad_message_of, launching};

/// What a renderer that heard its sound end exits with.
const HEARD_THE_END: u8 = 10;

/// Its pieces are longer than what goes in a message without asking for shared
/// memory, which there is none of for sound.
const FORMAT: AudioFormat = AudioFormat {
    sample_rate: 96_000,
    channels: 8,
};

/// Two pieces and a half.
const FRAMES: u32 = 9_600;

/// The renderer's side of [`FORMAT`]'s sound: [`FRAMES`] of it, and then the
/// process ends, by how that went.
struct Short(std::sync::Mutex<u32>);

impl AudioSource for Short {
    fn render(&self, _: u32, frames: u32, samples: &mut Vec<f32>) -> Rendered {
        let mut left = self.0.lock().unwrap();
        let renders = frames.min(*left);
        *left -= renders;
        samples.resize(renders as usize * usize::from(FORMAT.channels), 0.25);
        if *left == 0 {
            Rendered::Last
        } else {
            Rendered::All
        }
    }

    fn event(&self, event: AudioEvent) {
        if let AudioEvent::Stopped {
            frame,
            reason: StopReason::Ended,
            ..
        } = event
        {
            let all = frame == u64::from(FRAMES);
            std::process::exit(if all { HEARD_THE_END.into() } else { 9 });
        }
    }
}

/// Reads the channel to the browser until the one for sound comes, for `then`.
struct UntilConnected<F>(Option<F>);

impl<F: FnOnce(ipc::channel_end::ChannelEnd<Channel>)> Handler<Channel> for UntilConnected<F> {
    fn message(&mut self, mut received: Received<'_, Channel>) -> Result<(), BadMessage> {
        // The first is what a renderer starts with, and no `RendererMsg`.
        if received.destination() == to_renderer::MAIN
            && let Ok(Routed {
                msg: RendererMsg::AudioChannel { end },
                ..
            }) = received.decode::<Routed<RendererMsg>>()
        {
            let then = self.0.take().expect("it comes once");
            then(end.expect("there is one to be had"));
        }
        Ok(())
    }
}

/// A process that is a renderer for its sound alone. `start` has the way to
/// the browser, `then` the channel it asked for by that.
fn renderer_with(
    start: impl FnOnce(&ChannelLink),
    then: impl FnOnce(ipc::channel_end::ChannelEnd<Channel>) + Send + 'static,
) -> ! {
    let channel = ipc::platform::inherited().expect("its end of the channel");
    let (link, endpoint) = endpoint::endpoint(channel, config(false));
    let (io, io_handle) = IoLoop::new().expect("a way to wait");
    io_handle.serve(endpoint, UntilConnected(Some(then)));
    std::thread::spawn(move || io.run());
    start(&link);
    loop {
        std::thread::sleep(std::time::Duration::from_secs(60));
    }
}

/// A renderer that plays one short sound, and ends as it has been heard.
pub(crate) fn plays() -> ! {
    let output = Arc::new(std::sync::OnceLock::<AudioOutput>::new());
    let connects = output.clone();
    renderer_with(
        |link| {
            let output = output.get_or_init(|| AudioOutput::new(BrowserSender::over(link.clone())));
            let source = Short(std::sync::Mutex::new(FRAMES));
            let stream = output.open(FORMAT, Arc::new(source)).expect("one stream");
            assert!(stream.play());
            // It plays until the process ends.
            std::mem::forget(stream);
        },
        move |end| connects.get().expect("it asked").connected(Some(end)),
    )
}

fn ask(link: &ChannelLink) {
    let request = Routed {
        local_root: None,
        msg: RendererHostMsg::RequestAudioChannel,
    };
    link.send(to_browser::HOST, &request).unwrap();
}

/// Makes nothing of what it is told.
struct Ignores;

impl Handler<Channel> for Ignores {
    fn message(&mut self, _message: Received<'_, Channel>) -> Result<(), BadMessage> {
        Ok(())
    }
}

/// No renderer of ours: it sends sound that nobody asked it for.
pub(crate) fn sends_what_nobody_asked_for() -> ! {
    renderer_with(ask, |end| {
        let channel = end.into_channel().expect("a channel");
        let (link, endpoint) = endpoint::endpoint(channel, protocol::audio::config(false));
        // Served, or nothing is written on Windows. It stays, whatever becomes
        // of its channel.
        let (io, io_handle) = IoLoop::new().expect("a way to wait");
        io_handle.serve(endpoint, Ignores);
        std::thread::spawn(move || io.run());
        let stream = AudioStreamId(1);
        let open = AudioHostRequest::Open {
            stream,
            format: FORMAT,
        };
        let data = AudioHostRequest::Data {
            stream,
            piece: 0,
            samples: BoundedBigBuffer::try_new(vec![0; 32]).unwrap(),
            last: true,
        };
        link.send(protocol::audio::TO_BROWSER, &open).unwrap();
        link.send(protocol::audio::TO_BROWSER, &data).unwrap();
    })
}

/// Nor this: it asks for its channel again.
pub(crate) fn asks_twice() -> ! {
    renderer_with(
        |link| {
            ask(link);
            ask(link);
        },
        |_end| {},
    )
}

#[test]
fn what_a_renderer_process_plays_is_heard_to_its_end() {
    let (hears, heard) = mpsc::sync_channel(1);
    let manager = audio::FakeAudioManager::new(48_000, move |frames: &[audio::StereoFrame]| {
        if frames
            .iter()
            .any(|[left, right]| *left > 0.2 && *right > 0.2)
        {
            let _ = hears.try_send(());
        }
    });
    let partition = in_memory().with_audio(AudioService::new(Box::new(manager)));
    let (mut web_contents, host_rx) = tab_launched(
        launching("a renderer that plays"),
        false,
        gfx::SystemColors::DEFAULT,
        partition,
    );
    heard.recv_timeout(TIMEOUT).expect("its sound");
    loop {
        match host_rx.recv_timeout(TIMEOUT).expect("the tab hears") {
            browser::ContentsEvent::Renderer {
                msg: RendererHostMsg::RendererGone,
                ..
            } => break,
            browser::ContentsEvent::BadMessage { reason, .. } => panic!("{reason:?}"),
            _ => {}
        }
    }
    web_contents.on_renderer_message(&RendererHostMsg::RendererGone);
    let exit = web_contents.renderer_exit().expect("ended");
    assert_eq!(
        exit.status.and_then(|status| status.code()),
        Some(HEARD_THE_END.into())
    );
    web_contents.shutdown();
}

#[test]
fn a_renderer_whose_sound_is_no_renderers_is_ended() {
    for (role, reason) in [
        (
            "sound nobody asked for",
            BadMessageReason::AudioRequest(audio::BadAudioRequest::DataNotAskedFor),
        ),
        (
            "a second channel for its sound",
            BadMessageReason::SecondAudioChannel,
        ),
    ] {
        let (mut web_contents, host_rx) = tab_launched(
            launching(role),
            false,
            gfx::SystemColors::DEFAULT,
            in_memory(),
        );
        assert_eq!(bad_message_of(&mut web_contents, &host_rx), reason);
        assert!(web_contents.is_crashed(), "{role}");
        web_contents.shutdown();
    }
}
