// SPDX-License-Identifier: GPL-3.0-or-later
//! Native "Save PDF" file dialog for the PDF export.
//!
//! Linux: GtkFileChooserNative, which is the XDG desktop portal dialog when a
//! portal is running and the GTK dialog otherwise. Windows: IFileSaveDialog
//! (pick_win.rs). macOS: NSSavePanel (macos.rs). The path returned here is the
//! user's own answer from a native dialog: that dialog is the consent for
//! writing exactly that file (see the gate comment on `export_pdf`).

use std::path::{Path, PathBuf};

/// Append `.pdf` unless the name already ends with it (in any case), keeping
/// dots the user typed before it (`notes.v1` -> `notes.v1.pdf`).
pub fn ensure_pdf_extension(p: &Path) -> PathBuf {
    let has_pdf = p.extension().and_then(|e| e.to_str()).is_some_and(|e| e.eq_ignore_ascii_case("pdf"));
    if has_pdf {
        return p.to_path_buf();
    }
    let mut s = p.as_os_str().to_os_string();
    s.push(".pdf");
    PathBuf::from(s)
}

/// Show the native save dialog, modal to `win`. Ok(None) when the user
/// cancelled. `dir` is where it opens, `name` the suggested file name.
pub fn save_dialog(win: &tauri::Window, title: &str, accept: &str, dir: &Path, name: &str) -> Result<Option<PathBuf>, String> {
    imp::save_dialog(win, title, accept, dir, name)
}

#[cfg(target_os = "linux")]
mod imp {
    use super::*;
    use gtk::prelude::*;
    use std::cell::RefCell;
    use std::rc::Rc;

    pub fn save_dialog(win: &tauri::Window, title: &str, accept: &str, dir: &Path, name: &str) -> Result<Option<PathBuf>, String> {
        let (tx, rx) = std::sync::mpsc::channel::<Option<PathBuf>>();
        let w = win.clone();
        let title = title.to_string();
        let accept = accept.to_string();
        let dir = dir.to_path_buf();
        let name = name.to_string();
        win.run_on_main_thread(move || {
            let parent = w.gtk_window().ok().map(|g| g.upcast::<gtk::Window>());
            // The native dialog goes through the XDG portal when one is available.
            let dlg = gtk::FileChooserNative::new(
                Some(&title),
                parent.as_ref(),
                gtk::FileChooserAction::Save,
                Some(&accept),
                None,
            );
            dlg.set_modal(true);
            dlg.set_do_overwrite_confirmation(true);
            if !dir.as_os_str().is_empty() {
                let _ = dlg.set_current_folder(&dir);
            }
            dlg.set_current_name(&name);
            let filter = gtk::FileFilter::new();
            filter.set_name(Some("PDF"));
            filter.add_pattern("*.pdf");
            filter.add_pattern("*.PDF");
            dlg.add_filter(filter);
            // Hold the dialog until it answers, so the closure and the native
            // object stay alive while the portal window is up.
            let hold: Rc<RefCell<Option<gtk::FileChooserNative>>> = Rc::new(RefCell::new(Some(dlg.clone())));
            let done = tx.clone();
            let hold2 = hold.clone();
            dlg.connect_response(move |d, resp| {
                let picked = if resp == gtk::ResponseType::Accept { d.file().and_then(|f| f.path()) } else { None };
                d.hide();
                let _ = done.send(picked);
                let _ = hold2.borrow_mut().take();
            });
            dlg.show();
        })
        .map_err(|e| format!("PDF export: save dialog: {e}"))?;
        rx.recv_timeout(std::time::Duration::from_secs(30 * 60))
            .map_err(|_| "PDF export: save dialog did not answer".to_string())
    }
}

#[cfg(windows)]
mod imp {
    use super::*;

    pub fn save_dialog(win: &tauri::Window, title: &str, _accept: &str, dir: &Path, name: &str) -> Result<Option<PathBuf>, String> {
        let owner = win.hwnd().map(|h| h.0 as isize).unwrap_or(0);
        let start = dir.to_str().map(str::to_string);
        crate::pick_win::save_pdf(owner, title.to_string(), name.to_string(), start).map(|p| p.map(PathBuf::from))
    }
}

#[cfg(target_os = "macos")]
mod imp {
    use super::*;

    pub fn save_dialog(win: &tauri::Window, title: &str, accept: &str, dir: &Path, name: &str) -> Result<Option<PathBuf>, String> {
        let (tx, rx) = std::sync::mpsc::channel::<Option<String>>();
        let w = win.clone();
        let title = title.to_string();
        let accept = accept.to_string();
        let dir = dir.to_path_buf();
        let name = name.to_string();
        win.run_on_main_thread(move || {
            let nsw = w.ns_window().unwrap_or(std::ptr::null_mut());
            crate::macos::save_panel(nsw, &title, &accept, &dir, &name, move |p| {
                let _ = tx.send(p);
            });
        })
        .map_err(|e| format!("PDF export: save dialog: {e}"))?;
        rx.recv_timeout(std::time::Duration::from_secs(30 * 60))
            .map_err(|_| "PDF export: save dialog did not answer".to_string())
            .map(|p| p.map(PathBuf::from))
    }
}

#[cfg(not(any(target_os = "linux", windows, target_os = "macos")))]
mod imp {
    use super::*;

    pub fn save_dialog(_win: &tauri::Window, _title: &str, _accept: &str, _dir: &Path, _name: &str) -> Result<Option<PathBuf>, String> {
        Err("PDF export: no save dialog on this platform".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pdf_extension_is_added_once() {
        assert_eq!(ensure_pdf_extension(Path::new("/a/note")), PathBuf::from("/a/note.pdf"));
        assert_eq!(ensure_pdf_extension(Path::new("/a/note.pdf")), PathBuf::from("/a/note.pdf"));
        assert_eq!(ensure_pdf_extension(Path::new("/a/note.PDF")), PathBuf::from("/a/note.PDF"));
        assert_eq!(ensure_pdf_extension(Path::new("/a/note.v1")), PathBuf::from("/a/note.v1.pdf"));
    }
}
