// Prevents additional console window on Windows in release, DO NOT REMOVE!!
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() {
    // The same executable is also the plugin host (E6f): third-party plugins run in a child
    // process started with this argument, so a crashing plugin cannot take the app down.
    if std::env::args().nth(1).as_deref() == Some(nusic_studio_lib::plugin_host::proto::HOST_ARG) {
        nusic_studio_lib::plugin_host::run();
        return;
    }
    nusic_studio_lib::run()
}
