//! System file dialogs off the UI thread.
//!
//! rfd's dialogs block until the user answers. Run on the UI thread, they stop the window's event
//! loop, and desktops that ping windows (GNOME's "not responding" check) flag the editor while the
//! dialog is open. Each dialog here runs on its own thread instead; the window that asked polls
//! [`Pending::poll`] every frame and is woken when the answer arrives.

use std::path::PathBuf;
use std::sync::mpsc;

/// A dialog that is open, with what to do with its answer (`T`).
pub(crate) struct Pending<T> {
    rx: mpsc::Receiver<Option<PathBuf>>,
    purpose: Option<T>,
}

/// The answer to a dialog: the purpose it was opened for and the path chosen (`None` = cancelled).
pub(crate) type Answer<T> = (T, Option<PathBuf>);

impl<T> Pending<T> {
    /// Run `dialog` (which builds and shows an rfd dialog) on a new thread. When it returns,
    /// `viewport` of `ctx` is repainted so its next frame picks the answer up.
    pub(crate) fn spawn(
        purpose: T,
        ctx: Option<egui::Context>,
        viewport: egui::ViewportId,
        dialog: impl FnOnce() -> Option<PathBuf> + Send + 'static,
    ) -> Self {
        let (tx, rx) = mpsc::channel();
        // If no thread can be started, `tx` is dropped with the closure and the next poll reports
        // the dialog as cancelled.
        let _ = std::thread::Builder::new().name("file-dialog".into()).spawn(move || {
            let _ = tx.send(dialog());
            if let Some(ctx) = ctx {
                ctx.request_repaint_of(viewport);
            }
        });
        Pending { rx, purpose: Some(purpose) }
    }

    /// The answer, once the dialog is closed (a dialog whose thread died counts as cancelled).
    pub(crate) fn poll(&mut self) -> Option<Answer<T>> {
        let path = match self.rx.try_recv() {
            Ok(path) => path,
            Err(mpsc::TryRecvError::Empty) => return None,
            Err(mpsc::TryRecvError::Disconnected) => None,
        };
        self.purpose.take().map(|p| (p, path))
    }
}

/// Poll the dialog in `slot`, clearing the slot once it has answered.
pub(crate) fn take_answer<T>(slot: &mut Option<Pending<T>>) -> Option<Answer<T>> {
    let answer = slot.as_mut()?.poll();
    if answer.is_some() {
        *slot = None;
    }
    answer
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_answer_arrives_once_with_its_purpose() {
        let mut slot = Some(Pending::spawn(7, None, egui::ViewportId::ROOT, || Some(PathBuf::from("a"))));
        let answer = loop {
            if let Some(a) = take_answer(&mut slot) {
                break a;
            }
            std::thread::yield_now();
        };
        assert_eq!(answer, (7, Some(PathBuf::from("a"))));
        assert!(slot.is_none());
        assert!(take_answer(&mut slot).is_none());
    }

    #[test]
    fn a_dialog_whose_thread_panics_counts_as_cancelled() {
        let mut slot: Option<Pending<u8>> =
            Some(Pending::spawn(1, None, egui::ViewportId::ROOT, || panic!("dialog failed")));
        let answer = loop {
            if let Some(a) = take_answer(&mut slot) {
                break a;
            }
            std::thread::yield_now();
        };
        assert_eq!(answer, (1, None));
    }
}
