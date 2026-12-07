use plist::Value as PlistValue;
use serde::Serialize;
use smartstring::alias::String as SmartString;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Serialize)]
pub struct MacAppInfo {
    pub name: SmartString,
    pub path: SmartString,
    pub bundle_id: Option<SmartString>,
}

fn plist_string(info: &PlistValue, key: &str) -> Option<SmartString> {
    info.as_dictionary()
        .and_then(|dict| dict.get(key))
        .and_then(PlistValue::as_string)
        .filter(|value| !value.trim().is_empty())
        .map(SmartString::from)
}

fn read_bundle_info(app_bundle: &Path) -> (Option<SmartString>, Option<SmartString>) {
    let info_path = app_bundle.join("Contents/Info.plist");
    let Ok(info) = PlistValue::from_file(&info_path) else {
        return (None, None);
    };

    let display_name = plist_string(&info, "CFBundleDisplayName")
        .or_else(|| plist_string(&info, "CFBundleName"))
        .or_else(|| plist_string(&info, "CFBundleExecutable"));
    let bundle_id = plist_string(&info, "CFBundleIdentifier");
    (display_name, bundle_id)
}

fn path_stem(path: &Path) -> Option<SmartString> {
    path.file_stem()
        .or_else(|| path.file_name())
        .and_then(|name| name.to_str())
        .filter(|name| !name.trim().is_empty())
        .map(SmartString::from)
}

fn is_app_bundle(path: &Path) -> bool {
    path.is_dir()
        && path
            .extension()
            .is_some_and(|extension| extension.eq_ignore_ascii_case("app"))
}

pub fn bundle_process_pattern(bundle: &Path) -> Option<String> {
    if !bundle.is_absolute() || !is_app_bundle(bundle) {
        return None;
    }
    let contents = bundle.canonicalize().ok()?.join("Contents");
    if !contents.symlink_metadata().ok()?.is_dir() || !contents.join("Info.plist").is_file() {
        return None;
    }

    // A Mihomo rule uses commas as separators even inside the pattern.
    let path = regex::escape(contents.to_str()?)
        .replace(',', r"\x2c")
        .replace('\n', r"\n")
        .replace('\r', r"\r");
    // Mihomo compiles process regexes case-insensitively by default, even on case-sensitive APFS.
    Some(format!("(?-i)^{path}/"))
}

fn collect_installed_macos_apps(dirs: impl IntoIterator<Item = PathBuf>) -> Vec<MacAppInfo> {
    let mut bundles = Vec::new();

    for root in dirs {
        let mut pending_dirs = vec![root];
        while let Some(dir) = pending_dirs.pop() {
            let Ok(entries) = std::fs::read_dir(dir) else { continue };
            for entry in entries.flatten() {
                let path = entry.path();
                if is_app_bundle(&path) {
                    bundles.push(path);
                    continue;
                }

                // Do not follow directory symlinks: they can form cycles outside
                // /Applications. Symlinked .app bundles above are still included.
                if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
                    pending_dirs.push(path);
                }
            }
        }
    }

    let mut apps = Vec::new();
    for path in bundles {
        let (display_name, bundle_id) = read_bundle_info(&path);
        let Some(name) = display_name.or_else(|| path_stem(&path)) else {
            continue;
        };
        apps.push(MacAppInfo {
            name,
            path: SmartString::from(path.to_string_lossy().as_ref()),
            bundle_id,
        });
    }

    apps.sort_by(|a, b| a.name.cmp(&b.name).then_with(|| a.path.cmp(&b.path)));
    apps.dedup_by(|a, b| a.path == b.path);
    apps
}

pub fn get_installed_macos_apps() -> Vec<MacAppInfo> {
    let mut dirs = vec![PathBuf::from("/Applications"), PathBuf::from("/System/Applications")];
    if let Ok(home) = std::env::var("HOME") {
        dirs.push(PathBuf::from(home).join("Applications"));
    }

    collect_installed_macos_apps(dirs)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_main_binary_and_nested_helpers_inside_the_canonical_bundle() -> anyhow::Result<()> {
        let directory = tempfile::tempdir()?;
        let bundle = directory.path().join("Example, [Beta].APP");
        std::fs::create_dir_all(bundle.join("Contents"))?;
        std::fs::write(bundle.join("Contents/Info.plist"), "")?;
        let alias = directory.path().join("Alias.app");
        std::os::unix::fs::symlink(&bundle, &alias)?;

        let pattern = bundle_process_pattern(&alias).ok_or_else(|| anyhow::anyhow!("missing bundle rule"))?;
        assert!(!pattern.contains(','));
        let regex = regex::Regex::new(&pattern)?;
        let contents = bundle.canonicalize()?.join("Contents");

        for executable in [
            "MacOS/Example",
            "Frameworks/Example Helper.app/Contents/MacOS/Example Helper",
            "XPCServices/Agent.xpc/Contents/MacOS/Agent",
        ] {
            assert!(regex.is_match(&contents.join(executable).to_string_lossy()));
        }
        assert!(!regex.is_match(&bundle.join("ContentsOther/MacOS/Example").to_string_lossy()));
        assert!(!regex.is_match("/Applications/Other.app/Contents/MacOS/Example"));
        assert!(bundle_process_pattern(&directory.path().join("Moved.app")).is_none());
        Ok(())
    }

    #[test]
    fn collects_apps_from_application_subdirectories_without_helpers() -> std::io::Result<()> {
        let root = std::env::temp_dir().join(format!("clash-verge-mac-apps-{}", std::process::id()));
        let wechat = root.join("微信.app");
        let nested = root.join("Utilities").join("Nested.app");
        let helper = wechat.join("Contents/Frameworks/Helper.app");

        std::fs::create_dir_all(&helper)?;
        std::fs::create_dir_all(&nested)?;

        let apps = collect_installed_macos_apps(vec![root.clone()]);
        let paths = apps.iter().map(|app| app.path.as_str()).collect::<Vec<_>>();
        assert!(paths.contains(&wechat.to_string_lossy().as_ref()));
        assert!(paths.contains(&nested.to_string_lossy().as_ref()));
        assert!(!paths.contains(&helper.to_string_lossy().as_ref()));

        std::fs::remove_dir_all(root)
    }
}
