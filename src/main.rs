//! Fe16: a small, fast native Windows hex editor.
#![windows_subsystem = "windows"]

mod app;
mod clipboard;
mod dialogs;
mod doc;
mod encoding;
mod filedlg;
mod ids;
mod search;
mod settings;
mod theme;
mod util;
mod view;

use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE};

fn main() {
    let file = std::env::args_os().nth(1).map(std::path::PathBuf::from);
    let com = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) }.is_ok();
    let code = app::run(file);
    if com {
        unsafe { CoUninitialize() };
    }
    std::process::exit(code);
}
