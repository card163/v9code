//! The message being written: its text, pictures and files, and the messages queued behind a running turn.

use super::*;

/// An image pasted into the composer, waiting to be sent with the message.
pub(super) struct Pasted {
    /// The picture, prepared on its own thread (see `attach::Pending`).
    pub(super) pending: attach::Pending,
    /// The preview as a texture, made when the thread is done.
    pub(super) thumb: Option<egui::TextureHandle>,
    pub(super) size: [usize; 2],
    /// The picture at its original size (pasted pixels), for the enlarged view.
    pub(super) full: Option<Arc<egui::ColorImage>>,
    /// The file it was read from, read again at full size for the enlarged view.
    pub(super) path: Option<PathBuf>,
}

impl Pasted {
    /// Starts preparing pixels already in hand.
    pub(super) fn from_pixels(img: Arc<egui::ColorImage>) -> Pasted {
        let size = img.size;
        let full = Some(img.clone());
        Pasted { pending: attach::Pending::spawn(move || attach::prepare(&img)), thumb: None, size, full, path: None }
    }

    /// Starts reading and preparing a picture file.
    pub(super) fn from_file(path: std::path::PathBuf) -> Pasted {
        let source = Some(path.clone());
        Pasted { pending: attach::Pending::spawn(move || attach::prepare(&attach::decode_file(&path)?)), thumb: None, size: [64, 64], full: None, path: source }
    }

    /// Picks up the finished preview as a texture; false while the picture is still being prepared.
    pub(super) fn poll(&mut self, ctx: &egui::Context) -> Option<Result<(), String>> {
        if self.thumb.is_some() {
            return Some(Ok(()));
        }
        let got = self.pending.peek(|r| r.as_ref().map(|r| (r.preview.clone(), r.size)).map_err(Clone::clone))?;
        Some(got.map(|(preview, size)| {
            self.thumb = Some(ctx.load_texture("added-image", preview, egui::TextureOptions::LINEAR));
            self.size = size;
        }))
    }
}

/// A message held back while the agent is busy.
pub(super) type Queued = (String, Vec<Pasted>);

#[derive(Default)]
pub(super) struct Draft {
    pub(super) text: String,
    /// Images pasted into the box, sent with the next message.
    pub(super) images: Vec<Pasted>,
    /// Project files put in the box (chips above the text); their paths lead the next message.
    pub(super) files: Vec<PathBuf>,
    /// Pieces of files put in the box from the editor (chips like the files', with the lines); they follow the files in the next message.
    pub(super) snippets: Vec<crate::code::ToChat>,
    pub(super) search: String,
    pub(super) new_connection: Option<String>,
    pub(super) new_project: Option<String>,
    /// What is typed in the project menu's search box.
    pub(super) project_search: String,
}
