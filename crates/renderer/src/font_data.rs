//! How the renderer's text asks the browser of the system's fonts
//! (Chromium's `font_data_service::FontManager`, the renderer's end of
//! `FontDataService`): each a call the main thread waits for, every task
//! left queued, as a cookie read is. What the browser gives is kept by the
//! text's font collection, so each family, script and file is asked for
//! once.

use std::sync::Arc;

use protocol::control_channel::BrowserSender;
use protocol::renderer::{RendererHostMsg, RendererMsg};

use crate::task_queue::MainThreadScheduler;

// The text asks for as many files at once as the browser takes.
const _: () = assert!(text::FONT_FILES_PER_CALL == protocol::font::FONT_FILES_PER_CALL);
const _: () =
    assert!(text::FONT_UNIQUE_NAME_MAX_BYTES == protocol::font::FONT_UNIQUE_NAME_MAX_BYTES);

pub(crate) struct BrowserFontDataService {
    pub(crate) to_browser: BrowserSender,
    pub(crate) scheduler: Arc<MainThreadScheduler>,
}

impl text::FontDataService for BrowserFontDataService {
    fn family(&mut self, family: u32) -> Option<text::FontFamilyFaces> {
        let reply = self.scheduler.sync_call(|request_id| {
            #[expect(
                clippy::let_underscore_must_use,
                reason = "legacy unhandled send result"
            )]
            let _ = self
                .to_browser
                .send(RendererHostMsg::GetFontFamily { family, request_id });
        });
        match reply {
            Some(RendererMsg::FontFamily { faces, .. }) => faces.map(family_faces),
            _ => None,
        }
    }

    fn fallback(&mut self, script: [u8; 4]) -> Vec<u32> {
        let reply = self.scheduler.sync_call(|request_id| {
            #[expect(
                clippy::let_underscore_must_use,
                reason = "legacy unhandled send result"
            )]
            let _ = self
                .to_browser
                .send(RendererHostMsg::GetFontFallback { script, request_id });
        });
        match reply {
            Some(RendererMsg::FontFallback { families, .. }) => families,
            _ => Vec::new(),
        }
    }

    fn files(&mut self, files: &[u32]) -> Vec<Option<text::FontFileBytes>> {
        let reply = self.scheduler.sync_call(|request_id| {
            #[expect(
                clippy::let_underscore_must_use,
                reason = "legacy unhandled send result"
            )]
            let _ = self.to_browser.send(RendererHostMsg::GetFontFiles {
                files: files.to_vec(),
                request_id,
            });
        });
        match reply {
            Some(RendererMsg::FontFiles { files, .. }) => files
                .into_iter()
                .map(|file| {
                    // Mapped for as long as the collection has it: the
                    // font's glyphs are read from it as text is shaped and
                    // drawn.
                    let bytes: text::FontFileBytes = Arc::new(file?.map()?);
                    Some(bytes)
                })
                .collect(),
            _ => Vec::new(),
        }
    }

    fn unique_name(&mut self, name: &str) -> Option<(u32, u32)> {
        if name.is_empty() || name.len() > text::FONT_UNIQUE_NAME_MAX_BYTES {
            return None;
        }
        let reply = self.scheduler.sync_call(|request_id| {
            #[expect(
                clippy::let_underscore_must_use,
                reason = "legacy unhandled send result"
            )]
            let _ = self.to_browser.send(RendererHostMsg::GetFontUniqueName {
                name: name.to_owned(),
                request_id,
            });
        });
        match reply {
            Some(RendererMsg::FontUniqueName { face, .. }) => face,
            _ => None,
        }
    }
}

/// The names the browser gave, as the renderer's text takes them.
pub(crate) fn font_names(names: protocol::font::FontNames) -> text::FontNames {
    let protocol::font::FontNames {
        names,
        families,
        generics,
    } = names;
    text::FontNames {
        names,
        families,
        generics,
    }
}

fn family_faces(faces: protocol::font::FontFamilyFaces) -> text::FontFamilyFaces {
    text::FontFamilyFaces {
        name: faces.name,
        faces: faces
            .faces
            .into_iter()
            .map(|face| text::FontFace {
                file: face.file,
                index: face.index,
                weight: face.weight,
                style: match face.style {
                    protocol::font::FaceStyle::Normal => text::FaceStyle::Normal,
                    protocol::font::FaceStyle::Italic => text::FaceStyle::Italic,
                    protocol::font::FaceStyle::Oblique(angle) => text::FaceStyle::Oblique(angle),
                },
                width: face.width,
            })
            .collect(),
    }
}
