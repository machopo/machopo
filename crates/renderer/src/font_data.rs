//! How the renderer's text asks the browser of the system's fonts
//! (Chromium's `font_data_service::FontManager`, the renderer's end of
//! `FontDataService`): each a call the main thread waits for, every task
//! left queued, as a cookie read is. What the browser gives is kept by the
//! text's font collection, so each family, script and file is asked for
//! once. A call that fails (not sent, or the browser's answer refused or
//! let go of) is taken as a font the system doesn't have.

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
            self.to_browser
                .send(RendererHostMsg::GetFontFamily { family, request_id })
        });
        match reply {
            Ok(RendererMsg::FontFamily { faces, .. }) => faces.map(family_faces),
            _ => None,
        }
    }

    fn fallback(&mut self, script: [u8; 4], language: Option<gfx::HanLanguage>) -> Vec<u32> {
        if !script.iter().all(u8::is_ascii_alphabetic) {
            return Vec::new();
        }
        let reply = self.scheduler.sync_call(|request_id| {
            self.to_browser.send(RendererHostMsg::GetFontFallback {
                script,
                language,
                request_id,
            })
        });
        match reply {
            Ok(RendererMsg::FontFallback { families, .. }) => families,
            _ => Vec::new(),
        }
    }

    fn files(&mut self, files: &[u32]) -> Vec<Option<text::FontFileBytes>> {
        if files.is_empty() {
            return Vec::new();
        }
        let mut out = Vec::with_capacity(files.len());
        for chunk in files.chunks(text::FONT_FILES_PER_CALL) {
            let reply = self.scheduler.sync_call(|request_id| {
                self.to_browser.send(RendererHostMsg::GetFontFiles {
                    files: chunk.to_vec(),
                    request_id,
                })
            });
            match reply {
                Ok(RendererMsg::FontFiles { files, .. }) => {
                    out.extend(files.into_iter().map(|file| {
                        // Mapped for as long as the collection has it: the
                        // font's glyphs are read from it as text is shaped and
                        // drawn.
                        let bytes: text::FontFileBytes = Arc::new(file?.map()?);
                        Some(bytes)
                    }));
                }
                _ => out.extend(std::iter::repeat_with(|| None).take(chunk.len())),
            }
        }
        out
    }

    fn unique_name(&mut self, name: &str) -> Option<(u32, u32)> {
        if name.is_empty() || name.len() > text::FONT_UNIQUE_NAME_MAX_BYTES {
            return None;
        }
        let reply = self.scheduler.sync_call(|request_id| {
            self.to_browser.send(RendererHostMsg::GetFontUniqueName {
                name: name.to_owned(),
                request_id,
            })
        });
        match reply {
            Ok(RendererMsg::FontUniqueName { face, .. }) => face,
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

#[cfg(test)]
mod tests {
    use text::FontDataService as _;

    use super::*;

    #[test]
    fn font_data_service_guards_invalid_script_empty_files_and_chunks_over_limit() {
        let (tx, rx) =
            crossbeam_channel::unbounded::<protocol::renderer::Routed<RendererHostMsg>>();
        let (to_main, _to_comp, from_browser) = crate::channel();
        let responder = std::thread::spawn(move || {
            let mut chunk_sizes = Vec::new();
            let mut unexpected = 0usize;
            while let Ok(routed) = rx.recv() {
                match routed.msg {
                    RendererHostMsg::GetFontFiles { files, request_id } => {
                        let len = files.len();
                        chunk_sizes.push(len);
                        let _ = to_main.send(
                            None,
                            RendererMsg::FontFiles {
                                request_id,
                                files: std::iter::repeat_with(|| None).take(len).collect(),
                            },
                        );
                    }
                    RendererHostMsg::GetFontFallback { request_id, .. } => {
                        unexpected += 1;
                        let _ = to_main.send(
                            None,
                            RendererMsg::FontFallback {
                                request_id,
                                families: vec![99],
                            },
                        );
                    }
                    RendererHostMsg::GetFontUniqueName { request_id, .. } => {
                        unexpected += 1;
                        let _ = to_main.send(
                            None,
                            RendererMsg::FontUniqueName {
                                request_id,
                                face: Some((1, 0)),
                            },
                        );
                    }
                    other => panic!("unexpected font host message: {other:?}"),
                }
            }
            (chunk_sizes, unexpected)
        });

        let mut service = BrowserFontDataService {
            to_browser: tx.into(),
            scheduler: Arc::clone(&from_browser.scheduler),
        };

        // Non-ASCII-alphabetic script tags are rejected locally without IPC.
        assert!(service.fallback(*b"1234", None).is_empty());
        assert!(service.fallback(*b"Lat!", None).is_empty());

        // Empty file requests and invalid unique names are rejected locally.
        assert!(service.files(&[]).is_empty());
        assert!(service.unique_name("").is_none());
        assert!(
            service
                .unique_name(&"a".repeat(text::FONT_UNIQUE_NAME_MAX_BYTES + 1))
                .is_none()
        );

        // Requesting more than FONT_FILES_PER_CALL files splits into compliant chunks.
        let total = text::FONT_FILES_PER_CALL + 3;
        let ids: Vec<u32> = (0..total as u32).collect();
        let got = service.files(&ids);
        assert_eq!(got.len(), total);

        drop(service);
        let (chunk_sizes, unexpected) = responder.join().unwrap();
        assert_eq!(unexpected, 0);
        assert_eq!(chunk_sizes, vec![text::FONT_FILES_PER_CALL, 3]);
    }
}
