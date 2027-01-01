//! The browser's side of the system's fonts (Chromium's
//! `FontDataServiceImpl`): one thread for the process has them, and
//! answers every renderer's questions of them, which the IO thread checks
//! and passes on. Its own thread, as Chromium's runs on a sequence that
//! may wait: the first answer of a family opens each of its files, a few
//! milliseconds no renderer's other messages wait behind. The answer goes
//! straight to the renderer, whose main thread waits for it; one the channel
//! refuses (a file that couldn't be attached), or a question not answered
//! (a bad one, or no font thread), is told it failed in its place.

use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, OnceLock};

use base::memory::{self, Part};
use crossbeam_channel::Sender;
use protocol::font::{
    FONT_FILES_PER_CALL, FONT_UNIQUE_NAME_MAX_BYTES, FaceStyle, FontFace, FontFamilyFaces,
    FontNames,
};
use protocol::renderer::RendererMsg;
use protocol::request::Responder;
use renderer::RendererSender;
use text::{SystemFontManager, SystemFonts};

use crate::bad_message::BadMessageReason;

/// Whether this platform's renderers ask the browser for the system's
/// fonts (all three kinds: a process in a sandbox, one out of it, a thread
/// of the browser's). Elsewhere a renderer still finds them itself.
pub(crate) const SERVES_SYSTEM_FONTS: bool =
    cfg!(any(target_os = "linux", target_os = "macos", windows));

/// A renderer's question.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum FontRequest {
    Family {
        family: u32,
    },
    Fallback {
        script: [u8; 4],
        language: Option<gfx::HanLanguage>,
    },
    Files {
        files: Vec<u32>,
    },
    UniqueName {
        name: String,
    },
}

/// What answers a renderer's question, once.
pub(crate) type FontResponder = Responder<RendererSender>;

/// The font thread, and what the IO thread checks a question by.
pub(crate) struct FontDataService {
    requests: Sender<(FontResponder, FontRequest)>,
    names: FontNames,
    /// How many files the font thread has numbered: no renderer was given
    /// a number past them.
    files_numbered: Arc<AtomicU32>,
}

impl FontDataService {
    /// The process's, started the first time a renderer is given the
    /// system's fonts, which the thread finds then; none if it couldn't
    /// start. Whoever starts it waits for the names (what the renderer
    /// would have taken to find them itself, once for the process).
    pub(crate) fn get() -> Option<&'static Self> {
        static SERVICE: OnceLock<Option<FontDataService>> = OnceLock::new();
        SERVICE
            .get_or_init(|| Self::start(|| SystemFontManager::new(SystemFonts::find())))
            .as_ref()
    }

    /// A font thread with the fonts `fonts` makes there.
    pub(crate) fn start(
        fonts: impl FnOnce() -> SystemFontManager + Send + 'static,
    ) -> Option<Self> {
        let (requests, asked) = crossbeam_channel::unbounded::<(FontResponder, FontRequest)>();
        let (named, names) = crossbeam_channel::bounded(1);
        let files_numbered = Arc::new(AtomicU32::new(0));
        let numbered = files_numbered.clone();
        std::thread::Builder::new()
            .name("FontDataService".into())
            .spawn(move || {
                let _part = memory::part(Part::Fonts);
                let mut fonts = fonts();
                #[expect(
                    clippy::let_underscore_must_use,
                    reason = "legacy unhandled send result"
                )]
                let _ = named.send(font_names(fonts.names()));
                while let Ok((responder, request)) = asked.recv() {
                    // A renderer that has gone waits for nothing; one whose
                    // answer was refused is told the question failed.
                    responder.respond(|request_id| {
                        let answer = answer(&mut fonts, request, request_id);
                        // Before the renderer has the numbers (the answer
                        // is sent once made), the IO thread takes them.
                        numbered.store(fonts.files_numbered(), Ordering::Release);
                        answer
                    });
                }
            })
            .ok()?;
        let names = names.recv().ok()?;
        Some(Self {
            requests,
            names,
            files_numbered,
        })
    }

    /// What every renderer is given at the start.
    pub(crate) fn names(&self) -> &FontNames {
        &self.names
    }

    /// `request` from a renderer, which `responder` answers, on the IO
    /// thread: to the font thread if it is one the renderer may ask, else
    /// failed (`responder` dropped), and why it was bad.
    pub(crate) fn ask(
        &self,
        responder: FontResponder,
        request: FontRequest,
    ) -> Result<(), BadMessageReason> {
        let good = match &request {
            FontRequest::Family { family, .. } => *family < self.names.families,
            // An ISO 15924 tag: fontique looks it up as it is. Only Chinese
            // characters are asked for in a language's shapes.
            FontRequest::Fallback { script, language } => {
                script.iter().all(u8::is_ascii_alphabetic)
                    && (language.is_none() || script == b"Hani")
            }
            FontRequest::Files { files, .. } => {
                let numbered = self.files_numbered.load(Ordering::Acquire);
                !files.is_empty()
                    && files.len() <= FONT_FILES_PER_CALL
                    && files.iter().all(|&file| file < numbered)
            }
            FontRequest::UniqueName { name, .. } => {
                !name.is_empty() && name.len() <= FONT_UNIQUE_NAME_MAX_BYTES
            }
        };
        if !good {
            return Err(BadMessageReason::FontRequest);
        }
        // No font thread: the question, with its responder, dropped, and
        // so failed.
        let _no_font_thread = self.requests.send((responder, request));
        Ok(())
    }
}

/// `request`'s answer, the question numbered `request_id`.
fn answer(fonts: &mut SystemFontManager, request: FontRequest, request_id: u64) -> RendererMsg {
    match request {
        FontRequest::Family { family } => RendererMsg::FontFamily {
            request_id,
            faces: fonts.family(family).map(family_faces),
        },
        FontRequest::Fallback { script, language } => RendererMsg::FontFallback {
            request_id,
            families: fonts.fallback(script, language),
        },
        FontRequest::Files { files } => RendererMsg::FontFiles {
            request_id,
            files: files
                .iter()
                .map(|&file| ipc::file::ReadOnlyFile::open(fonts.file(file)?).ok())
                .collect(),
        },
        FontRequest::UniqueName { name } => RendererMsg::FontUniqueName {
            request_id,
            face: fonts.unique_name(&name),
        },
    }
}

fn font_names(names: &text::FontNames) -> FontNames {
    FontNames {
        names: names.names.clone(),
        families: names.families,
        generics: names.generics.clone(),
    }
}

fn family_faces(faces: text::FontFamilyFaces) -> FontFamilyFaces {
    FontFamilyFaces {
        name: faces.name,
        faces: faces
            .faces
            .into_iter()
            .map(|face| FontFace {
                file: face.file,
                index: face.index,
                weight: face.weight,
                style: match face.style {
                    text::FaceStyle::Normal => FaceStyle::Normal,
                    text::FaceStyle::Italic => FaceStyle::Italic,
                    text::FaceStyle::Oblique(angle) => FaceStyle::Oblique(angle),
                },
                width: face.width,
            })
            .collect(),
    }
}
