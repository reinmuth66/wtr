use std::ffi::OsStr;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use crate::browser::is_html;
use crate::kind::FileKind;

/// The first executable regular file called `name` in the folders of `path_var`.
pub fn find_in_path(name: &str, path_var: Option<&OsStr>) -> Option<PathBuf> {
    std::env::split_paths(path_var?)
        .map(|dir| dir.join(name))
        .find(|p| {
            std::fs::metadata(p)
                .map(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
                .unwrap_or(false)
        })
}

/// The nearest ancestor holding `.git` (a folder, or a file for a worktree).
pub fn repo_root(file: &Path) -> Option<PathBuf> {
    file.ancestors()
        .skip(1)
        .find(|dir| dir.join(".git").exists())
        .map(Path::to_path_buf)
}

/// Where an external viewer runs: the repository root, else the file's folder.
pub fn work_dir(file: &Path) -> PathBuf {
    repo_root(file)
        .or_else(|| file.parent().map(Path::to_path_buf))
        .unwrap_or_else(|| PathBuf::from("."))
}

/// Where a file goes when opened.
#[derive(Debug, PartialEq, Eq)]
pub enum Plan {
    /// A TUI tool run in this terminal while the viewer waits.
    Tui {
        exe: PathBuf,
        args: &'static [&'static str],
    },
    /// macOS `open`, not waited for.
    External,
    /// terminal-browser (`open` when no browser runs).
    Browse,
    Failed(String),
}

/// Decides where `path` opens: `alt` is `O`, otherwise `o` / Enter.
/// Only text kinds go to a TUI tool; images and the rest go to `open`.
pub fn plan(path: &Path, kind: FileKind, alt: bool, path_var: Option<&OsStr>) -> Plan {
    let special: Option<(&'static str, &'static [&'static str])> = match kind {
        FileKind::Image | FileKind::Other => return Plan::External,
        _ if !alt => None,
        FileKind::Text if is_html(path) => return Plan::Browse,
        FileKind::Csv => Some(("csvlens", &[])),
        FileKind::Tsv => Some(("csvlens", &["-t"])),
        FileKind::Json => Some(("fx", &[])),
        FileKind::Text => None,
    };
    if let Some((tool, args)) = special
        && let Some(exe) = find_in_path(tool, path_var)
    {
        return Plan::Tui { exe, args };
    }
    match find_in_path("nvim", path_var) {
        Some(exe) => Plan::Tui { exe, args: &[] },
        None => Plan::Failed("nvim not found".into()),
    }
}

/// The command for a `Plan::Tui`, run where the file's repository is.
pub fn tui_command(exe: &Path, args: &[&str], path: &Path) -> Command {
    let mut cmd = Command::new(exe);
    cmd.args(args).arg(path).current_dir(work_dir(path));
    cmd
}

/// Hands `path` to macOS `open` without waiting for it; a thread reaps it.
pub fn spawn_open(path: &Path) -> Result<(), String> {
    let mut child = Command::new("open")
        .arg(path)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("open: {e}"))?;
    std::thread::spawn(move || child.wait());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A folder on `PATH` holding executables called `names`.
    fn bin(names: &[&str]) -> tempfile::TempDir {
        let d = tempfile::tempdir().unwrap();
        for n in names {
            let p = d.path().join(n);
            std::fs::write(&p, "").unwrap();
            std::fs::set_permissions(&p, std::os::unix::fs::PermissionsExt::from_mode(0o755))
                .unwrap();
        }
        d
    }

    fn tui(d: &tempfile::TempDir, name: &str, args: &'static [&'static str]) -> Plan {
        Plan::Tui {
            exe: d.path().join(name),
            args,
        }
    }

    #[test]
    fn plans() {
        let all = bin(&["nvim", "csvlens", "fx"]);
        let pv = Some(all.path().as_os_str());
        let p = |name: &str, kind, alt| plan(Path::new(name), kind, alt, pv);
        for alt in [false, true] {
            assert_eq!(p("a.png", FileKind::Image, alt), Plan::External);
            assert_eq!(p("a.pdf", FileKind::Other, alt), Plan::External);
            assert_eq!(p("a.txt", FileKind::Text, alt), tui(&all, "nvim", &[]));
            assert_eq!(p("a.md", FileKind::Text, alt), tui(&all, "nvim", &[]));
        }
        assert_eq!(p("a.csv", FileKind::Csv, false), tui(&all, "nvim", &[]));
        assert_eq!(p("a.csv", FileKind::Csv, true), tui(&all, "csvlens", &[]));
        assert_eq!(
            p("a.tsv", FileKind::Tsv, true),
            tui(&all, "csvlens", &["-t"])
        );
        assert_eq!(p("a.json", FileKind::Json, true), tui(&all, "fx", &[]));
        assert_eq!(p("a.html", FileKind::Text, false), tui(&all, "nvim", &[]));
        assert_eq!(p("a.HTM", FileKind::Text, true), Plan::Browse);
    }

    #[test]
    fn missing_tools_fall_back_to_nvim() {
        let only = bin(&["nvim"]);
        let pv = Some(only.path().as_os_str());
        for (name, kind) in [
            ("a.csv", FileKind::Csv),
            ("a.tsv", FileKind::Tsv),
            ("a.json", FileKind::Json),
        ] {
            assert_eq!(
                plan(Path::new(name), kind, true, pv),
                tui(&only, "nvim", &[])
            );
        }
        let none = Some(OsStr::new(""));
        assert_eq!(
            plan(Path::new("a.json"), FileKind::Json, true, none),
            Plan::Failed("nvim not found".into())
        );
        // `open` and the browser need nothing on PATH.
        assert_eq!(
            plan(Path::new("a.png"), FileKind::Image, false, none),
            Plan::External
        );
        assert_eq!(
            plan(Path::new("a.html"), FileKind::Text, true, none),
            Plan::Browse
        );
    }

    #[test]
    fn finds_only_executables() {
        let d = tempfile::tempdir().unwrap();
        let exe = d.path().join("nvim");
        std::fs::write(&exe, "").unwrap();
        std::fs::write(d.path().join("fx"), "").unwrap();
        std::fs::set_permissions(&exe, std::os::unix::fs::PermissionsExt::from_mode(0o755))
            .unwrap();
        let pv = d.path().as_os_str();
        assert_eq!(find_in_path("nvim", Some(pv)), Some(exe));
        assert_eq!(find_in_path("fx", Some(pv)), None);
    }

    #[test]
    fn repo_root_with_git_file_or_dir() {
        let d = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(d.path().join("r/sub")).unwrap();
        std::fs::write(d.path().join("r/.git"), "gitdir: x").unwrap();
        assert_eq!(
            repo_root(&d.path().join("r/sub/a.txt")),
            Some(d.path().join("r"))
        );
        assert_eq!(work_dir(&d.path().join("a.txt")), d.path());
    }
}
