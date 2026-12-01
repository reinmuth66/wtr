use std::path::PathBuf;

/// Everything the main loop waits on.
pub enum AppEvent {
    Input(ratatui::crossterm::event::Event),
    Fs(Vec<PathBuf>),
    Loaded(crate::loader::Loaded),
    /// How an open sent to the browser thread went.
    Opened(crate::status::OpenReport),
}
