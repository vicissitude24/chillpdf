//! ChillPDF TWAIN helper.
//!
//!   chillpdf-twain --list                 print the installed TWAIN sources, one per line
//!   chillpdf-twain --scan <dir> [source]  scan with the driver's own window into <dir>,
//!                                         print the image files, one per line
//!
//! Exit codes: 0 done, 2 cancelled, 3 TWAIN is not installed, 4 no TWAIN scanner,
//! 1 any other error (message on stderr).
//!
//! A TWAIN driver is a DLL that is loaded into the program that scans, and it must have
//! the same bitness. ChillPDF therefore ships this helper twice (64-bit and 32-bit) and
//! never loads a driver into its own process.
//! Author: Jorge Maravilla
#![cfg_attr(windows, windows_subsystem = "windows")]

#[cfg(windows)]
mod twain;

fn main() {
    #[cfg(windows)]
    std::process::exit(twain::run(std::env::args().skip(1).collect()));
    #[cfg(not(windows))]
    {
        eprintln!("The TWAIN helper only runs on Windows.");
        std::process::exit(1);
    }
}
