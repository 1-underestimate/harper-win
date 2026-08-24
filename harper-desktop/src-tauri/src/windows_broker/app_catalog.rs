//! Discovers installed applications from Start Menu shortcuts.

use std::path::{Path, PathBuf};

use tracing::error;
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx, IPersistFile,
    STGM_READ,
};
use windows::Win32::UI::Shell::{IShellLinkW, ShellLink};
use windows::core::{HSTRING, Interface};

use crate::os_broker::AppSearchResult;

/// A discovered app: the fields `AppSearchIndex` needs plus the path `launch_app_bundle` runs.
struct Entry {
    result: AppSearchResult,
    path: Option<PathBuf>,
}

/// Executable names for well-known apps that Windows 11 may deliver without a Start Menu `.lnk`
/// pointing at a real file, for example Notepad's execution-alias stub. Paired with a display name
/// so they are still searchable even when `path_from_environment` finds nothing.
const CURATED_APPS: &[(&str, &str)] = &[
    ("notepad.exe", "Notepad"),
    ("msedge.exe", "Microsoft Edge"),
    ("chrome.exe", "Google Chrome"),
    ("slack.exe", "Slack"),
    ("discord.exe", "Discord"),
    ("winword.exe", "Microsoft Word"),
    ("outlook.exe", "Outlook"),
    ("code.exe", "Visual Studio Code"),
];

pub struct AppSearchIndex {
    entries: Vec<Entry>,
}

impl AppSearchIndex {
    pub fn new() -> Self {
        Self {
            entries: Vec::new(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    // ponytail: MSIX/Store apps without an execution alias are missed; enumerating shell:AppsFolder
    // and mapping AUMIDs would cover them.
    pub fn populate(&mut self) -> Result<(), String> {
        let mut entries = scan_start_menu_shortcuts();

        let mut seen: std::collections::BTreeSet<String> = entries
            .iter()
            .map(|entry| entry.result.bundle_id.clone())
            .collect();

        for (executable_name, display_name) in CURATED_APPS {
            if seen.insert((*executable_name).to_string()) {
                entries.push(Entry {
                    result: AppSearchResult {
                        name: (*display_name).to_string(),
                        bundle_id: (*executable_name).to_string(),
                    },
                    path: path_from_environment(executable_name),
                });
            }
        }

        entries.sort_by(|a, b| {
            a.result
                .name
                .to_lowercase()
                .cmp(&b.result.name.to_lowercase())
        });

        self.entries = entries;
        Ok(())
    }

    pub fn search(&self, query: &str) -> Vec<AppSearchResult> {
        let query = query.trim();

        if query.is_empty() {
            return self
                .entries
                .iter()
                .map(|entry| entry.result.clone())
                .collect();
        }

        if let Some(entry) = self
            .entries
            .iter()
            .find(|entry| entry.result.bundle_id == query)
        {
            return vec![entry.result.clone()];
        }

        let lower_query = query.to_lowercase();
        self.entries
            .iter()
            .filter(|entry| {
                entry.result.name.to_lowercase().contains(&lower_query)
                    || entry.result.bundle_id.to_lowercase().contains(&lower_query)
            })
            .map(|entry| entry.result.clone())
            .collect()
    }

    pub fn display_name(&self, executable_name: &str) -> Option<String> {
        self.entries
            .iter()
            .find(|entry| entry.result.bundle_id == executable_name)
            .map(|entry| entry.result.name.clone())
    }

    pub fn path(&self, executable_name: &str) -> Option<PathBuf> {
        self.entries
            .iter()
            .find(|entry| entry.result.bundle_id == executable_name)
            .and_then(|entry| entry.path.clone())
    }
}

/// Recursively finds `.lnk` shortcuts under both Start Menu roots and resolves each to an app entry.
///
/// COM setup (`CoInitializeEx`) and the `IShellLinkW` instance are created once and reused across
/// every shortcut: creating a COM instance per file would mean one COM activation for every `.lnk`
/// on disk, which is slow enough to notice on a real Start Menu.
fn scan_start_menu_shortcuts() -> Vec<Entry> {
    let mut shortcuts = Vec::new();
    for root in start_menu_roots() {
        collect_lnk_files(&root, &mut shortcuts);
    }

    if shortcuts.is_empty() {
        return Vec::new();
    }

    // SAFETY: single-threaded apartment init; ignored because another COM user on this thread may
    // have already initialised it, which is not an error for our purposes.
    let _ = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };

    let link: IShellLinkW =
        match unsafe { CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER) } {
            Ok(link) => link,
            Err(error) => {
                error!("Failed to create IShellLinkW instance: {error}");
                return Vec::new();
            }
        };
    let file: IPersistFile = match link.cast() {
        Ok(file) => file,
        Err(error) => {
            error!("Failed to cast IShellLinkW to IPersistFile: {error}");
            return Vec::new();
        }
    };

    let mut entries = Vec::new();
    let mut seen = std::collections::BTreeSet::new();

    for shortcut_path in shortcuts {
        let Some(stem) = shortcut_path.file_stem().and_then(|stem| stem.to_str()) else {
            continue;
        };

        if is_skippable_shortcut_name(stem) {
            continue;
        }

        let Some(target) = resolve_shortcut_target(&link, &file, &shortcut_path) else {
            continue;
        };

        let Some(executable_name) = executable_name_from_target(&target) else {
            continue;
        };

        if seen.insert(executable_name.clone()) {
            entries.push(Entry {
                result: AppSearchResult {
                    name: stem.to_string(),
                    bundle_id: executable_name,
                },
                path: Some(target),
            });
        }
    }

    entries
}

/// Resolves one shortcut's target path by reusing the caller's `IShellLinkW`/`IPersistFile` pair.
fn resolve_shortcut_target(
    link: &IShellLinkW,
    file: &IPersistFile,
    shortcut_path: &Path,
) -> Option<PathBuf> {
    let shortcut_path_str = shortcut_path.to_str()?;

    if let Err(error) = unsafe { file.Load(&HSTRING::from(shortcut_path_str), STGM_READ) } {
        error!(
            "Failed to load shortcut {}: {error}",
            shortcut_path.display()
        );
        return None;
    }

    let mut buf = [0u16; 260];
    if let Err(error) = unsafe { link.GetPath(&mut buf, std::ptr::null_mut(), 0) } {
        error!(
            "Failed to resolve shortcut {}: {error}",
            shortcut_path.display()
        );
        return None;
    }

    let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    if len == 0 {
        return None;
    }

    Some(PathBuf::from(String::from_utf16_lossy(&buf[..len])))
}

/// The lowercase exe file name Windows would report for a process running this target, or `None`
/// when the target is not an `.exe` (a folder, a document, an MSC console, and so on).
fn executable_name_from_target(target: &Path) -> Option<String> {
    let file_name = target.file_name()?.to_str()?;
    let extension = target.extension()?.to_str()?;

    if !extension.eq_ignore_ascii_case("exe") {
        return None;
    }

    Some(file_name.to_lowercase())
}

/// Shortcuts whose file stem marks them as not a launchable app: uninstallers, readmes, help links.
fn is_skippable_shortcut_name(stem: &str) -> bool {
    let lower = stem.to_lowercase();
    ["uninstall", "unins", "readme", "help"]
        .iter()
        .any(|needle| lower.contains(needle))
}

fn start_menu_roots() -> Vec<PathBuf> {
    ["ProgramData", "AppData"]
        .iter()
        .filter_map(|var| std::env::var(var).ok())
        .map(|root| Path::new(&root).join("Microsoft\\Windows\\Start Menu\\Programs"))
        .collect()
}

/// Recursively collects `.lnk` files under `dir`, ignoring directories that fail to read rather
/// than aborting the whole scan (a locked or permission-denied subfolder should not hide every
/// other app).
fn collect_lnk_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };

    for entry in entries.flatten() {
        let path = entry.path();

        if path.is_dir() {
            collect_lnk_files(&path, out);
        } else if path
            .extension()
            .and_then(|ext| ext.to_str())
            .is_some_and(|ext| ext.eq_ignore_ascii_case("lnk"))
        {
            out.push(path);
        }
    }
}

/// A readable name for an executable with no Start Menu entry, for example `Notepad`.
pub fn display_name_from_executable(executable_name: &str) -> String {
    let stripped = strip_exe_suffix_case_insensitive(executable_name);

    let mut chars = stripped.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
        None => executable_name.to_string(),
    }
}

fn strip_exe_suffix_case_insensitive(name: &str) -> &str {
    if name.len() >= 4 && name.is_char_boundary(name.len() - 4) {
        let tail = &name[name.len() - 4..];
        if tail.eq_ignore_ascii_case(".exe") {
            return &name[..name.len() - 4];
        }
    }

    name
}

/// Resolves an executable name against `PATH` and the Windows system directories.
pub fn path_from_environment(executable_name: &str) -> Option<PathBuf> {
    let mut search_dirs: Vec<PathBuf> = std::env::var_os("PATH")
        .map(|paths| std::env::split_paths(&paths).collect())
        .unwrap_or_default();

    if let Ok(system_root) = std::env::var("SystemRoot") {
        search_dirs.push(Path::new(&system_root).join("System32"));
        search_dirs.push(PathBuf::from(system_root));
    }

    search_dirs
        .into_iter()
        .map(|dir| dir.join(executable_name))
        .find(|candidate| candidate.is_file())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn skips_uninstall_and_readme_shortcuts() {
        assert!(is_skippable_shortcut_name("Uninstall Foo"));
        assert!(is_skippable_shortcut_name("unins000"));
        assert!(is_skippable_shortcut_name("README"));
        assert!(is_skippable_shortcut_name("Foo Help"));
        assert!(!is_skippable_shortcut_name("Foo Editor"));
    }

    #[test]
    fn display_name_from_executable_examples() {
        assert_eq!(display_name_from_executable("notepad.exe"), "Notepad");
        assert_eq!(display_name_from_executable("NOTEPAD.EXE"), "NOTEPAD");
        assert_eq!(display_name_from_executable("weird"), "Weird");
        assert_eq!(display_name_from_executable(""), "");
    }

    #[test]
    fn executable_name_from_target_lowercases_and_filters_non_exe() {
        assert_eq!(
            executable_name_from_target(Path::new(r"C:\Program Files\Foo\Foo.EXE")),
            Some("foo.exe".to_string())
        );
        assert_eq!(
            executable_name_from_target(Path::new(r"C:\Docs\readme.txt")),
            None
        );
        assert_eq!(
            executable_name_from_target(Path::new(r"C:\Some\Folder")),
            None
        );
    }

    fn sample_entries() -> Vec<Entry> {
        vec![
            Entry {
                result: AppSearchResult {
                    name: "Zeta App".to_string(),
                    bundle_id: "zeta.exe".to_string(),
                },
                path: None,
            },
            Entry {
                result: AppSearchResult {
                    name: "alpha App".to_string(),
                    bundle_id: "alpha.exe".to_string(),
                },
                path: None,
            },
        ]
    }

    fn sort_entries(mut entries: Vec<Entry>) -> Vec<Entry> {
        entries.sort_by(|a, b| {
            a.result
                .name
                .to_lowercase()
                .cmp(&b.result.name.to_lowercase())
        });
        entries
    }

    #[test]
    fn dedupe_and_sort_orders_case_insensitively() {
        let sorted = sort_entries(sample_entries());
        assert_eq!(
            sorted
                .iter()
                .map(|e| e.result.name.as_str())
                .collect::<Vec<_>>(),
            vec!["alpha App", "Zeta App"]
        );
    }

    fn index_from(entries: Vec<Entry>) -> AppSearchIndex {
        AppSearchIndex { entries }
    }

    #[test]
    fn search_empty_query_returns_everything() {
        let index = index_from(sample_entries());
        assert_eq!(index.search("").len(), 2);
        assert_eq!(index.search("   ").len(), 2);
    }

    #[test]
    fn search_exact_bundle_id_returns_single_result() {
        let index = index_from(sample_entries());
        let results = index.search("alpha.exe");
        assert_eq!(results.len(), 1);
        assert_eq!(results[0].bundle_id, "alpha.exe");
    }

    #[test]
    fn search_substring_matches_name_or_bundle_id_case_insensitively() {
        let index = index_from(sample_entries());
        let results = index.search("ZET");
        assert_eq!(results.len(), 1);
        assert_eq!(results[0].name, "Zeta App");

        let results = index.search("alp");
        assert_eq!(results.len(), 1);
        assert_eq!(results[0].bundle_id, "alpha.exe");
    }
}
