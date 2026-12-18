//! The operating system's folder picker.

use std::path::{Path, PathBuf};

/// Show the native folder picker and block until it closes. Returns `None` if cancelled.
///
/// Call this off the UI thread: the dialog is modal and can stay open indefinitely.
pub fn pick_folder(title: &str, start: Option<&Path>) -> Option<PathBuf> {
    let mut dialog = rfd::FileDialog::new().set_title(title);
    if let Some(dir) = start.and_then(existing_dir) {
        dialog = dialog.set_directory(dir);
    }
    #[cfg(windows)]
    if let Some(console) = console::ConsoleWindow::get() {
        // Owning the dialog by the console window keeps it in front of the terminal (Windows
        // Terminal parents its pseudo-console window to the visible tab window for this).
        dialog = dialog.set_parent(&console);
    }
    dialog.pick_folder()
}

/// The deepest existing folder at or above `p`, so a half-typed path still starts nearby.
fn existing_dir(p: &Path) -> Option<PathBuf> {
    let mut cur = Some(p);
    while let Some(c) = cur {
        if !c.as_os_str().is_empty() && c.is_dir() {
            return Some(c.to_path_buf());
        }
        cur = c.parent();
    }
    None
}

#[cfg(windows)]
mod console {
    use std::num::NonZeroIsize;

    use raw_window_handle::{
        DisplayHandle, HandleError, HasDisplayHandle, HasWindowHandle, RawWindowHandle, Win32WindowHandle, WindowHandle,
    };

    unsafe extern "system" {
        fn GetConsoleWindow() -> isize;
    }

    pub struct ConsoleWindow(NonZeroIsize);

    impl ConsoleWindow {
        pub fn get() -> Option<Self> {
            // SAFETY: GetConsoleWindow takes no arguments and only returns a handle (or 0).
            NonZeroIsize::new(unsafe { GetConsoleWindow() }).map(Self)
        }
    }

    impl HasWindowHandle for ConsoleWindow {
        fn window_handle(&self) -> Result<WindowHandle<'_>, HandleError> {
            let raw = RawWindowHandle::Win32(Win32WindowHandle::new(self.0));
            // SAFETY: the console window outlives the dialog, which is modal and closes before
            // this value is dropped.
            Ok(unsafe { WindowHandle::borrow_raw(raw) })
        }
    }

    impl HasDisplayHandle for ConsoleWindow {
        fn display_handle(&self) -> Result<DisplayHandle<'_>, HandleError> {
            Ok(DisplayHandle::windows())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn start_dir_falls_back_to_nearest_existing_parent() {
        let t = tempfile::tempdir().unwrap();
        let half_typed = t.path().join("does-not").join("exist-yet");
        assert_eq!(existing_dir(&half_typed).as_deref(), Some(t.path()));
        assert_eq!(existing_dir(Path::new("")), None);
    }
}
