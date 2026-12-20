// SPDX-License-Identifier: GPL-3.0-or-later
//! Native "Save PDF" file dialog for the PDF export.
//!
//! Linux: the XDG desktop portal FileChooser (org.freedesktop.portal.Desktop)
//! is tried first, so the desktop's own file picker is used. When no portal
//! answers, the code falls back to GtkFileChooserNative. Windows:
//! IFileSaveDialog (pick_win.rs). macOS: NSSavePanel (macos.rs). The path
//! returned here is the user's own answer from a native dialog: that dialog is
//! the consent for writing exactly that file (see the gate comment on
//! `export_pdf`).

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

/// What to do with the path the Save dialog returned (F6).
#[derive(Debug, PartialEq, Eq)]
pub enum PdfTarget {
    /// Write here: the dialog's own answer, or the `.pdf`-suffixed name when
    /// nothing exists there yet (so no overwrite happens behind the user).
    Write(PathBuf),
    /// The user typed a name without `.pdf` and `<name>.pdf` already exists.
    /// The dialog confirmed nothing for that file, so it must be asked again
    /// with exactly that name: the native dialog then shows its own overwrite
    /// prompt before it returns.
    AskAgain { dir: PathBuf, name: String },
}

/// Decide the output for a dialog answer. A name already ending in `.pdf` is
/// written as is (the dialog did the overwrite check for it). Otherwise the
/// suffix is appended; if anything already sits at the suffixed path (a file,
/// a dir or a symlink, dangling or not) the dialog is shown again for it
/// instead of silently replacing it.
pub fn pdf_target(chosen: &Path) -> PdfTarget {
    let target = ensure_pdf_extension(chosen);
    if target.as_path() == chosen {
        return PdfTarget::Write(target);
    }
    if std::fs::symlink_metadata(&target).is_err() {
        return PdfTarget::Write(target);
    }
    let dir = target.parent().map(Path::to_path_buf).unwrap_or_default();
    let name = target.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    PdfTarget::AskAgain { dir, name }
}

/// The user's Downloads directory, resolved by Tauri (XDG user-dirs on Linux,
/// the Known Folder on Windows, ~/Downloads on macOS). Falls back to the home
/// directory, then to an empty path (the dialog then picks its own start).
pub fn downloads_dir<R: tauri::Runtime>(paths: &tauri::path::PathResolver<R>) -> PathBuf {
    paths.download_dir().ok().filter(|p| p.is_dir())
        .or_else(|| paths.home_dir().ok())
        .unwrap_or_default()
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
    use std::os::unix::ffi::OsStrExt;
    use std::rc::Rc;
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, Instant};

    use dbus::arg::{PropMap, RefArg, Variant};
    use dbus::blocking::Connection;
    use dbus::message::MatchRule;
    use dbus::Path as DPath;

    const PORTAL_DEST: &str = "org.freedesktop.portal.Desktop";
    const PORTAL_PATH: &str = "/org/freedesktop/portal/desktop";
    const PORTAL_IFACE: &str = "org.freedesktop.portal.FileChooser";
    const REQUEST_IFACE: &str = "org.freedesktop.portal.Request";
    const CALL: Duration = Duration::from_secs(30);
    const WAIT: Duration = Duration::from_secs(30 * 60);

    enum PortalError {
        /// The portal could not be reached: use the in-process GTK dialog.
        Unavailable(String),
        /// The portal answered the request, but not with a file.
        Failed(String),
    }

    fn session_connection() -> Result<Connection, String> {
        if std::env::var_os("DBUS_SESSION_BUS_ADDRESS").is_some() {
            return Connection::new_session().map_err(|e| e.message().unwrap_or("no session bus").to_string());
        }
        // Like secrets.rs: use the systemd user bus socket, never libdbus's
        // X11 autolaunch (which would start a bus as a side effect).
        match std::env::var_os("XDG_RUNTIME_DIR").map(|d| PathBuf::from(d).join("bus")) {
            Some(s) if s.exists() => Connection::new_address(&format!("unix:path={}", s.display()))
                .map_err(|e| e.message().unwrap_or("no session bus").to_string()),
            _ => Err("no D-Bus session bus".into()),
        }
    }

    /// The request object path the portal specification predicts for a call
    /// with `token` from the unique name `sender` (":1.42" -> "1_42").
    pub(super) fn request_path(sender: &str, token: &str) -> String {
        let who = sender.trim_start_matches(':').replace('.', "_");
        format!("/org/freedesktop/portal/desktop/request/{who}/{token}")
    }

    /// The portal returns file:// URIs; only a local file path is acceptable.
    pub(super) fn uri_to_path(uri: &str) -> Option<PathBuf> {
        url::Url::parse(uri).ok()?.to_file_path().ok()
    }

    fn portal_save_dialog(title: &str, accept: &str, dir: &Path, name: &str) -> Result<Option<PathBuf>, PortalError> {
        let conn = session_connection().map_err(PortalError::Unavailable)?;
        let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
        let token = format!("opensidian_pdf_{}_{}", std::process::id(), stamp);
        let sender = conn.unique_name().to_string();
        let expected = request_path(&sender, &token);

        let mut opts: PropMap = std::collections::HashMap::new();
        opts.insert("handle_token".into(), Variant(Box::new(token.clone())));
        opts.insert("modal".into(), Variant(Box::new(true)));
        if !accept.is_empty() {
            opts.insert("accept_label".into(), Variant(Box::new(accept.to_string())));
        }
        if !name.is_empty() {
            opts.insert("current_name".into(), Variant(Box::new(name.to_string())));
        }
        if !dir.as_os_str().is_empty() {
            let mut bytes = dir.as_os_str().as_bytes().to_vec();
            bytes.push(0);
            opts.insert("current_folder".into(), Variant(Box::new(bytes)));
        }
        let filters: Vec<(String, Vec<(u32, String)>)> =
            vec![("PDF".into(), vec![(0u32, "*.pdf".into()), (0u32, "*.PDF".into())])];
        opts.insert("filters".into(), Variant(Box::new(filters)));

        let done: Arc<Mutex<Option<(u32, PropMap)>>> = Arc::new(Mutex::new(None));
        let slot = done.clone();
        let rule = MatchRule::new_signal(REQUEST_IFACE, "Response").with_path(expected.clone());
        let mut match_token = conn
            .add_match(rule, move |(code, results): (u32, PropMap), _: &Connection, _: &dbus::Message| {
                *slot.lock().unwrap() = Some((code, results));
                false
            })
            .map_err(|e| PortalError::Unavailable(format!("portal match rule: {}", e.message().unwrap_or("failed"))))?;

        let call = conn.with_proxy(PORTAL_DEST, PORTAL_PATH, CALL).method_call::<(DPath<'static>,), _, _, _>(
            PORTAL_IFACE,
            "SaveFile",
            ("", title, opts),
        );
        let request: DPath<'static> = match call {
            Ok((p,)) => p,
            Err(e) => {
                let _ = conn.remove_match(match_token);
                return Err(PortalError::Unavailable(format!(
                    "{}: {}",
                    e.name().unwrap_or("org.freedesktop.DBus.Error.Failed"),
                    e.message().unwrap_or("SaveFile failed")
                )));
            }
        };
        if request.to_string() != expected {
            let _ = conn.remove_match(match_token);
            let slot = done.clone();
            let rule = MatchRule::new_signal(REQUEST_IFACE, "Response").with_path(request.clone());
            match_token = match conn.add_match(rule, move |(code, results): (u32, PropMap), _: &Connection, _: &dbus::Message| {
                *slot.lock().unwrap() = Some((code, results));
                false
            }) {
                Ok(t) => t,
                Err(e) => return Err(PortalError::Failed(format!("PDF export: XDG portal: {}", e.message().unwrap_or("match rule failed")))),
            };
        }

        let end = Instant::now() + WAIT;
        let answer = loop {
            if let Some(v) = done.lock().unwrap().take() {
                break Some(v);
            }
            if Instant::now() >= end {
                let _ = conn.with_proxy(PORTAL_DEST, request.clone(), CALL).method_call::<(), _, _, _>(REQUEST_IFACE, "Close", ());
                break None;
            }
            if let Err(e) = conn.process(Duration::from_millis(100)) {
                let _ = conn.remove_match(match_token);
                return Err(PortalError::Failed(format!("PDF export: XDG portal: {}", e.message().unwrap_or("bus read failed"))));
            }
        };
        let _ = conn.remove_match(match_token);
        let Some((code, results)) = answer else {
            return Err(PortalError::Failed("PDF export: the XDG save dialog did not answer".into()));
        };
        match code {
            0 => {
                let uris: Vec<String> = results
                    .get("uris")
                    .and_then(|v| v.0.as_iter())
                    .map(|it| it.filter_map(|x| x.as_str().map(str::to_string)).collect())
                    .unwrap_or_default();
                match uris.first().and_then(|u| uri_to_path(u)) {
                    Some(p) => Ok(Some(p)),
                    None => Err(PortalError::Failed("PDF export: the XDG save dialog returned no local path".into())),
                }
            }
            1 => Ok(None),
            _ => Err(PortalError::Failed("PDF export: the XDG save dialog failed".into())),
        }
    }

    pub fn save_dialog(win: &tauri::Window, title: &str, accept: &str, dir: &Path, name: &str) -> Result<Option<PathBuf>, String> {
        match portal_save_dialog(title, accept, dir, name) {
            Ok(p) => return Ok(p),
            Err(PortalError::Failed(e)) => return Err(e),
            Err(PortalError::Unavailable(why)) => {
                eprintln!("[pdf] XDG portal unavailable, using GTK dialog: {why}");
            }
        }
        gtk_save_dialog(win, title, accept, dir, name)
    }

    fn gtk_save_dialog(win: &tauri::Window, title: &str, accept: &str, dir: &Path, name: &str) -> Result<Option<PathBuf>, String> {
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

    // F6: typing `report` when `report.pdf` exists must not truncate it
    // silently; the dialog is asked again for `report.pdf`.
    #[test]
    fn appended_pdf_suffix_never_overwrites_without_the_dialog() {
        let d = std::env::temp_dir().join(format!("opensidian-f6-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        // free name: suffix appended, written there
        assert_eq!(pdf_target(&d.join("fresh")), PdfTarget::Write(d.join("fresh.pdf")));
        // already .pdf (any case): the dialog's own answer, as is
        std::fs::write(d.join("kept.PDF"), b"old").unwrap();
        assert_eq!(pdf_target(&d.join("kept.PDF")), PdfTarget::Write(d.join("kept.PDF")));
        // `report.pdf` exists, the user typed `report`: ask again
        std::fs::write(d.join("report.pdf"), b"old").unwrap();
        assert_eq!(pdf_target(&d.join("report")), PdfTarget::AskAgain { dir: d.clone(), name: "report.pdf".into() });
        assert_eq!(std::fs::read(d.join("report.pdf")).unwrap(), b"old");
        // a dangling symlink at the suffixed name counts as existing
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(d.join("nowhere"), d.join("link.pdf")).unwrap();
            assert_eq!(pdf_target(&d.join("link")), PdfTarget::AskAgain { dir: d.clone(), name: "link.pdf".into() });
        }
        // a directory there too
        std::fs::create_dir(d.join("sub.pdf")).unwrap();
        assert!(matches!(pdf_target(&d.join("sub")), PdfTarget::AskAgain { .. }));
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn xdg_portal_request_path_and_uri_parsing() {
        let p = imp::request_path(":1.42", "tok");
        assert_eq!(p, "/org/freedesktop/portal/desktop/request/1_42/tok");
        let uri = |s: &str| imp::uri_to_path(s);
        assert_eq!(uri("file:///tmp/a%20b.pdf"), Some(PathBuf::from("/tmp/a b.pdf")));
        assert_eq!(uri("https://example.com/a.pdf"), None);
        assert_eq!(uri("not a uri"), None);
    }
}

