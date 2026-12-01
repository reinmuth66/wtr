//! `status.json`: how an open went, for the tool that writes the state file.

use std::io;
use std::path::Path;

use serde::Serialize;

/// The name of the status file, next to the state file.
pub const STATUS_FILE: &str = "status.json";

#[derive(Serialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Phase {
    /// A TUI tool (nvim, csvlens, fx) took over the terminal.
    Started,
    /// That tool exited and the viewer is back.
    Ended,
    /// Handed to macOS `open`.
    External,
    /// terminal-browser was told to show it.
    Browsed,
    /// Could not be opened; `message` says why.
    Failed,
}

/// One step of an open. `id` is the request's, or `None` for a key press.
#[derive(Serialize, Clone, Debug, PartialEq, Eq)]
pub struct OpenReport {
    pub id: Option<u64>,
    pub phase: Phase,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
}

impl OpenReport {
    pub fn new(id: Option<u64>, phase: Phase) -> Self {
        Self {
            id,
            phase,
            message: None,
        }
    }

    pub fn failed(id: Option<u64>, message: impl Into<String>) -> Self {
        Self {
            id,
            phase: Phase::Failed,
            message: Some(message.into()),
        }
    }
}

pub fn status_bytes(report: &OpenReport) -> Vec<u8> {
    serde_json::to_vec(&serde_json::json!({ "open": report })).unwrap_or_default()
}

/// Writes `status.json` in `dir` through a temporary file and a rename, so a
/// reader never sees it half written.
pub fn write_status(dir: &Path, report: &OpenReport) -> io::Result<()> {
    let tmp = dir.join(format!(".{STATUS_FILE}.{}.tmp", std::process::id()));
    std::fs::write(&tmp, status_bytes(report))?;
    std::fs::rename(&tmp, dir.join(STATUS_FILE))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    fn parsed(r: &OpenReport) -> Value {
        serde_json::from_slice(&status_bytes(r)).unwrap()
    }

    #[test]
    fn shapes() {
        assert_eq!(
            parsed(&OpenReport::new(Some(3), Phase::Started)),
            json!({"open": {"id": 3, "phase": "started"}})
        );
        assert_eq!(
            parsed(&OpenReport::new(None, Phase::Ended)),
            json!({"open": {"id": null, "phase": "ended"}})
        );
        assert_eq!(
            parsed(&OpenReport::failed(Some(4), "fx not found")),
            json!({"open": {"id": 4, "phase": "failed", "message": "fx not found"}})
        );
        for (phase, name) in [(Phase::External, "external"), (Phase::Browsed, "browsed")] {
            assert_eq!(
                parsed(&OpenReport::new(Some(1), phase))["open"]["phase"],
                name
            );
        }
    }

    #[test]
    fn written_next_to_the_state_file_without_leftovers() {
        let d = tempfile::tempdir().unwrap();
        write_status(d.path(), &OpenReport::new(Some(1), Phase::Started)).unwrap();
        write_status(d.path(), &OpenReport::new(Some(1), Phase::Ended)).unwrap();
        let v: Value =
            serde_json::from_slice(&std::fs::read(d.path().join("status.json")).unwrap()).unwrap();
        assert_eq!(v, json!({"open": {"id": 1, "phase": "ended"}}));
        let names: Vec<_> = std::fs::read_dir(d.path())
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(names, ["status.json"]);
    }
}
