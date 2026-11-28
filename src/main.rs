// A window when started without arguments; command-line mode (see cli.rs) otherwise.
#![cfg_attr(not(test), windows_subsystem = "windows")]

mod addons;
mod admin;
mod art;
mod camera;
mod cli;
mod core;
mod find;
mod firstrun;
mod gui;
mod hosted;
mod install;
mod integrity;
mod ldb;
mod library;
mod net;
mod pak;
mod recorder;
mod recording;
mod sessions;
mod settings;
mod shares;
mod signin;
mod transfer;
mod update;
mod vault;

fn main() {
    update::clean_up();
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.is_empty() {
        gui::run();
    } else {
        // a windows-subsystem exe has no console: borrow the one it was started from
        unsafe {
            windows_sys::Win32::System::Console::AttachConsole(windows_sys::Win32::System::Console::ATTACH_PARENT_PROCESS);
        }
        std::process::exit(cli::run(args));
    }
}
