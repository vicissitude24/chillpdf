// ChillPDF desktop entry point. Author: Jorge Maravilla
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() {
    chillpdf_lib::run()
}
