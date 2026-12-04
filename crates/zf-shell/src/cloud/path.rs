use std::path::{Path, PathBuf};
use zenfile_core::model::{
    cloud_at, cloud_child, cloud_root, cloud_source, is_cloud, is_virtual, reader_root, Action,
};

pub const CLOUD_LOCAL_OPERATION_MESSAGE: &str = "云盘目录可浏览；本地文件操作暂未开放";

pub fn provider_name(id: &str) -> &str {
    if let Some(provider) = crate::cloud::PROVIDERS.iter().find(|p| p.id == id) {
        return provider.display_name;
    }
    #[cfg(debug_assertions)]
    if id == "mock" {
        return "mock（调试）";
    }
    "未知云盘"
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum OpenPathPlan {
    Navigate(PathBuf),
    Local(PathBuf),
    Reject,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SplitPathPlan {
    Navigate(PathBuf),
    Reader(PathBuf),
    Parent,
    Reject,
}

fn cloud_namespace_suffix(path: &Path) -> Option<Option<u8>> {
    const ROOT: &[u8] = b"::{ZENFILE-CLOUD}";
    let text = path.to_string_lossy();
    let offset = text
        .as_bytes()
        .windows(ROOT.len())
        .position(|window| window.eq_ignore_ascii_case(ROOT))?;
    Some(text.as_bytes().get(offset + ROOT.len()).copied())
}

/// Detect the reserved cloud root with a valid namespace boundary. The root
/// may be nested in an archive/reader wrapper, but only the canonical colon
/// form at the start of the whole path is a valid cloud path (`is_cloud` makes
/// that distinction).
#[cfg_attr(not(test), allow(dead_code))]
pub fn has_cloud_namespace(path: &Path) -> bool {
    cloud_namespace_suffix(path)
        .is_some_and(|first| first.is_none_or(|byte| matches!(byte, b':' | b'/' | b'\\')))
}

/// Fail-closed recognition for root lookalikes anywhere in the path text,
/// including an illegal separator after the reserved root. Archive and reader
/// wrappers can otherwise hide a malformed cloud source from prefix guards.
pub fn cloud_namespace_candidate(path: &Path) -> bool {
    cloud_namespace_suffix(path).is_some()
}

pub fn malformed_cloud_namespace(path: &Path) -> bool {
    cloud_namespace_candidate(path) && !is_cloud(path)
}

/// Cloud roots are directories by construction. Remote children must use the
/// current `Entry::is_dir`; this function never probes the local filesystem.
pub fn known_cloud_directory(path: &Path) -> bool {
    path == cloud_root() || cloud_source(path).is_some_and(|(_, remote)| remote.is_empty())
}

pub fn cloud_relative_path(root: &Path, relative: &Path) -> Option<PathBuf> {
    if relative.is_absolute() {
        return None;
    }
    let (provider, remote) = cloud_source(root)?;
    let mut path = cloud_at(&provider, &remote)?;
    for segment in relative.to_string_lossy().split(['/', '\\']) {
        if segment.is_empty() || segment == "." {
            continue;
        }
        if segment == ".." {
            return None;
        }
        path = cloud_child(&path, segment)?;
    }
    Some(path)
}

pub fn open_path_plan(path: &Path, entry_is_dir: Option<bool>) -> OpenPathPlan {
    if malformed_cloud_namespace(path) {
        return OpenPathPlan::Reject;
    }
    if !is_cloud(path) {
        return OpenPathPlan::Local(path.to_path_buf());
    }
    if entry_is_dir == Some(true) || known_cloud_directory(path) {
        OpenPathPlan::Navigate(path.to_path_buf())
    } else {
        OpenPathPlan::Reject
    }
}

/// Navigation-bar favorites have no current `Entry` to classify. A valid cloud
/// favorite is therefore a remote-navigation attempt, never a local open.
pub fn open_via_policy_plan(path: &Path, entry_is_dir: Option<bool>) -> OpenPathPlan {
    if is_cloud(path) {
        OpenPathPlan::Navigate(path.to_path_buf())
    } else {
        open_path_plan(path, entry_is_dir)
    }
}

pub fn split_path_plan(
    path: &Path,
    entry_is_dir: Option<bool>,
    local_is_dir: bool,
    opens_in_app: bool,
) -> SplitPathPlan {
    if cloud_namespace_candidate(path) {
        return match open_path_plan(path, entry_is_dir) {
            OpenPathPlan::Navigate(path) => SplitPathPlan::Navigate(path),
            _ => SplitPathPlan::Reject,
        };
    }
    if local_is_dir || is_virtual(path) {
        SplitPathPlan::Navigate(path.to_path_buf())
    } else if opens_in_app {
        SplitPathPlan::Reader(reader_root(path))
    } else {
        SplitPathPlan::Parent
    }
}

pub fn contains_cloud<I, P>(paths: I) -> bool
where
    I: IntoIterator<Item = P>,
    P: AsRef<Path>,
{
    paths
        .into_iter()
        .any(|path| cloud_namespace_candidate(path.as_ref()))
}

pub fn local_paths_allowed<I, P>(paths: I) -> bool
where
    I: IntoIterator<Item = P>,
    P: AsRef<Path>,
{
    !contains_cloud(paths)
}

pub fn local_operation_denial<I, P>(paths: I) -> Option<&'static str>
where
    I: IntoIterator<Item = P>,
    P: AsRef<Path>,
{
    contains_cloud(paths).then_some(CLOUD_LOCAL_OPERATION_MESSAGE)
}

pub fn selection_cloud_action_paths(action: &Action, selected: &[PathBuf]) -> Vec<PathBuf> {
    let mut paths = match action {
        Action::CopySel { .. } | Action::CutSel { .. } | Action::DeleteSel { .. }
        | Action::ShowPropertiesSelected { .. } => {
            selected.to_vec()
        }
        Action::RenameStart { path, .. } => path
            .clone()
            .or_else(|| selected.first().cloned())
            .into_iter()
            .collect(),
        Action::Rename { .. } | Action::OpenWithCurrent { .. } => {
            selected.first().cloned().into_iter().collect()
        }
        _ => Vec::new(),
    };
    paths.retain(|path| cloud_namespace_candidate(path));
    paths
}

/// Actions that carry their own local-operation targets. Selection/current-tab
/// targets are added by `App` at the same reducer boundary.
pub fn direct_cloud_action_paths(action: &Action) -> Vec<PathBuf> {
    let mut paths = Vec::new();
    match action {
        Action::OpenExternal { path }
        | Action::RevealFolder(path)
        | Action::JumpToShortcut(path)
        | Action::OpenInExplorer { path }
        | Action::OpenWith { path }
        | Action::OpenInReader { path }
        | Action::OpenArchive { path }
        | Action::OpenPreview(path)
        | Action::OpenStaged { path } => paths.push(path.clone()),
        Action::CopyPaths(targets)
        | Action::CutPaths(targets)
        | Action::DeletePaths(targets)
        | Action::StageAdd { paths: targets } => paths.extend(targets.iter().cloned()),
        Action::ShowProperties { path }
        | Action::UnlockFile { path }
        | Action::SetFileAttributes { path, .. }
        | Action::ApplyFolderIcon { path, .. }
        | Action::ResetFolderIcon { path }
        | Action::RefreshIconCache { path }
        | Action::OpenHashVerify { path }
        | Action::FilePickerNavigate { path }
        | Action::FilePickerConfirm { path }
        | Action::SetAccessRight { path, .. }
        | Action::RemoveAccessPrincipal { path, .. }
        | Action::FormatDrive { path, .. }
        | Action::OpenFormat { path }
        | Action::OpenDiskCleanup { path }
        | Action::OpenSpaceAnalysis { path }
        | Action::SpaceRescan { path }
        | Action::SpaceReveal { path }
        | Action::CreateShare { path, .. } => paths.push(path.clone()),
        Action::SetBackground { path } => paths.extend(path.iter().cloned()),
        Action::MoveTo {
            paths: targets,
            dest,
        }
        | Action::CopyTo {
            paths: targets,
            dest,
        } => {
            paths.extend(targets.iter().cloned());
            paths.push(dest.clone());
        }
        Action::ExtractArchive { src, dst } => {
            paths.push(src.clone());
            paths.push(dst.clone());
        }
        Action::CompressArchive {
            paths: targets,
            dst,
            ..
        } => {
            paths.extend(targets.iter().cloned());
            paths.push(dst.clone());
        }
        Action::SpaceFocus { path, focus } => {
            paths.push(path.clone());
            paths.push(focus.clone());
        }
        Action::SpaceBack { path } | Action::SpaceForward { path } | Action::SpaceHome { path } => {
            paths.push(path.clone())
        }
        _ => {}
    }
    paths.retain(|path| cloud_namespace_candidate(path));
    paths
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use zenfile_core::model::{cloud_provider_root, Action};

    #[test]
    fn cloud_provider_display_name_handles_debug_mock() {
        assert_eq!(provider_name("pan123"), "123 云盘");
        assert_eq!(provider_name("unknown"), "未知云盘");
        #[cfg(debug_assertions)]
        assert_eq!(provider_name("mock"), "mock（调试）");
    }

    #[test]
    fn cloud_open_plan_navigates_directories_without_local_probes() {
        let root = cloud_root();
        let provider = cloud_provider_root("mock").unwrap();
        let child = PathBuf::from("::{ZENFILE-CLOUD}:mock/docs");

        assert_eq!(
            open_path_plan(&root, None),
            OpenPathPlan::Navigate(root.clone())
        );
        assert_eq!(
            open_path_plan(&provider, None),
            OpenPathPlan::Navigate(provider)
        );
        assert_eq!(
            open_path_plan(&child, Some(true)),
            OpenPathPlan::Navigate(child.clone())
        );
    }

    #[test]
    fn cloud_open_plan_rejects_files_and_unknown_paths_before_local_open() {
        let file = PathBuf::from("::{ZENFILE-CLOUD}:mock/readme.txt");
        let unknown = PathBuf::from("::{ZENFILE-CLOUD}:mock/not-listed");

        assert_eq!(open_path_plan(&file, Some(false)), OpenPathPlan::Reject);
        assert_eq!(open_path_plan(&file, None), OpenPathPlan::Reject);
        assert_eq!(open_path_plan(&unknown, None), OpenPathPlan::Reject);
        assert_eq!(
            open_path_plan(Path::new("::{ZENFILE-CLOUD}:../bad"), None),
            OpenPathPlan::Reject
        );
    }

    #[test]
    fn cloud_namespace_detection_catches_malformed_paths_before_shell() {
        assert!(has_cloud_namespace(Path::new("::{ZENFILE-CLOUD}")));
        assert!(has_cloud_namespace(Path::new("::{ZENFILE-CLOUD}:../bad")));
        assert!(!has_cloud_namespace(Path::new(r"C:\Temp")));
    }

    #[test]
    fn cloud_namespace_detection_is_case_insensitive_and_separator_bounded() {
        for path in [
            "::{ZENFILE-CLOUD}",
            "::{zenfile-cloud}",
            "::{ZeNfIlE-cLoUd}",
            "::{ZENFILE-CLOUD}:mock/docs",
            "::{ZENFILE-CLOUD}/mock/docs",
            r"::{ZENFILE-CLOUD}\mock\docs",
        ] {
            assert!(has_cloud_namespace(Path::new(path)), "{path}");
        }
        for path in [
            "::{ZENFILE-CLOUD}mock",
            "::{ZENFILE-CLOUD}.mock",
            "::{ZENFILE-CLOUD}-mock",
            "::{ZENFILE-CLOUD} mock",
        ] {
            assert!(!has_cloud_namespace(Path::new(path)), "{path}");
        }
    }

    #[test]
    fn cloud_namespace_variants_fail_closed_before_local_open() {
        for path in [
            "::{zenfile-cloud}",
            "::{ZeNfIlE-cLoUd}:mock/docs",
            "::{ZENFILE-CLOUD}/mock/docs",
            r"::{ZENFILE-CLOUD}\mock\docs",
            "::{ZENFILE-CLOUD}mock",
            "::{ZENFILE-CLOUD}-mock",
        ] {
            assert!(!is_cloud(Path::new(path)), "{path}");
            assert_eq!(
                open_path_plan(Path::new(path), Some(true)),
                OpenPathPlan::Reject,
                "{path}"
            );
        }
    }

    #[test]
    fn cloud_namespace_candidate_detects_reserved_root_inside_virtual_wrappers() {
        for path in [
            r"::{ZENFILE-ARCHIVE}:::{ZENFILE-CLOUD}-bad\|",
            r"::{ZENFILE-ARCHIVE}:C:\Temp\::{zenfile-cloud}:mock\bundle.zip|docs",
            r"::{ZENFILE-READER}:::{ZENFILE-CLOUD}-bad",
            r"::{ZENFILE-READER}:C:\Temp\::{ZeNfIlE-cLoUd}\note.txt",
        ] {
            assert!(cloud_namespace_candidate(Path::new(path)), "{path}");
            assert!(malformed_cloud_namespace(Path::new(path)), "{path}");
            assert_eq!(
                open_path_plan(Path::new(path), Some(true)),
                OpenPathPlan::Reject,
                "{path}"
            );
        }
        assert!(!has_cloud_namespace(Path::new(
            r"::{ZENFILE-ARCHIVE}:::{ZENFILE-CLOUD}-bad\|"
        )));
        assert!(has_cloud_namespace(Path::new(
            r"::{ZENFILE-ARCHIVE}:C:\Temp\::{zenfile-cloud}:mock\bundle.zip|docs"
        )));
        assert!(has_cloud_namespace(Path::new(
            r"::{ZENFILE-READER}:C:\Temp\::{ZENFILE-CLOUD}"
        )));
        for path in [
            r"C:\Temp\ZENFILE-CLOUD\bundle.zip",
            r"::{ZENFILE-ARCHIVE}:C:\Temp\bundle.zip|docs",
            r"::{ZENFILE-READER}:C:\Temp\note.txt",
        ] {
            assert!(!cloud_namespace_candidate(Path::new(path)), "{path}");
        }
    }

    #[test]
    fn cloud_relative_navigation_stays_virtual_and_rejects_parent_segments() {
        let root = PathBuf::from("::{ZENFILE-CLOUD}:mock/docs");
        assert_eq!(
            cloud_relative_path(&root, Path::new("child")),
            Some(PathBuf::from("::{ZENFILE-CLOUD}:mock/docs/child"))
        );
        assert_eq!(cloud_relative_path(&root, Path::new("../bad")), None);
        assert_eq!(
            cloud_relative_path(&root, Path::new(r"child\file.txt")),
            Some(PathBuf::from("::{ZENFILE-CLOUD}:mock/docs/child/file.txt"))
        );
    }

    #[test]
    fn cloud_favorite_policy_attempts_remote_navigation_without_local_open() {
        let favorite = PathBuf::from("::{ZENFILE-CLOUD}:mock/favorites/docs");
        let cloud_file = PathBuf::from("::{ZENFILE-CLOUD}:mock/favorites/readme.txt");

        assert_eq!(
            open_via_policy_plan(&favorite, None),
            OpenPathPlan::Navigate(favorite.clone())
        );
        assert_eq!(
            open_via_policy_plan(&cloud_file, Some(false)),
            OpenPathPlan::Navigate(cloud_file)
        );
        assert_eq!(
            open_via_policy_plan(Path::new("::{ZENFILE-CLOUD}/../bad"), None),
            OpenPathPlan::Reject
        );
        assert_eq!(
            open_via_policy_plan(Path::new("::{ZENFILE-CLOUD}-bad"), Some(true)),
            OpenPathPlan::Reject
        );
        let local = PathBuf::from(r"C:\Temp\readme.txt");
        assert_eq!(
            open_via_policy_plan(&local, Some(false)),
            OpenPathPlan::Local(local)
        );
    }

    #[test]
    fn local_open_plan_keeps_existing_filesystem_routing() {
        let file = PathBuf::from(r"C:\Temp\readme.txt");
        assert_eq!(
            open_path_plan(&file, Some(false)),
            OpenPathPlan::Local(file.clone())
        );
    }

    #[test]
    fn cloud_split_plan_navigates_directories_and_rejects_files() {
        let dir = PathBuf::from("::{ZENFILE-CLOUD}:mock/docs");
        let file = PathBuf::from("::{ZENFILE-CLOUD}:mock/readme.txt");

        assert_eq!(
            split_path_plan(&dir, Some(true), false, false),
            SplitPathPlan::Navigate(dir.clone())
        );
        assert_eq!(
            split_path_plan(&file, Some(false), false, false),
            SplitPathPlan::Reject
        );
    }

    #[test]
    fn local_split_plan_preserves_directory_reader_and_parent_routes() {
        let dir = PathBuf::from(r"C:\Temp");
        let file = PathBuf::from(r"C:\Temp\readme.txt");

        assert_eq!(
            split_path_plan(&dir, Some(true), true, false),
            SplitPathPlan::Navigate(dir)
        );
        assert_eq!(
            split_path_plan(&file, Some(false), false, true),
            SplitPathPlan::Reader(reader_root(&file))
        );
        assert_eq!(
            split_path_plan(&file, Some(false), false, false),
            SplitPathPlan::Parent
        );
    }

    #[test]
    fn cloud_local_operation_guard_rejects_mixed_paths() {
        let local = PathBuf::from(r"C:\Temp\local.txt");
        let cloud = PathBuf::from("::{ZENFILE-CLOUD}:mock/readme.txt");

        assert!(local_operation_denial(std::iter::once(&local)).is_none());
        assert!(local_operation_denial([&local, &cloud]).is_some());
        assert!(contains_cloud(&[local, cloud]));
        assert!(
            local_operation_denial(std::iter::once(PathBuf::from("::{ZENFILE-CLOUD}:../bad")))
                .is_some()
        );
    }

    #[test]
    fn cloud_actions_are_classified_before_shell_or_ops() {
        let cloud = PathBuf::from("::{ZENFILE-CLOUD}:mock/readme.txt");
        for action in [
            Action::OpenExternal {
                path: cloud.clone(),
            },
            Action::DeletePaths(vec![cloud.clone()]),
            Action::CopyPaths(vec![cloud.clone()]),
            Action::CutPaths(vec![cloud.clone()]),
            Action::OpenInExplorer {
                path: cloud.clone(),
            },
            Action::RevealFolder(cloud.clone()),
            Action::OpenWith {
                path: cloud.clone(),
            },
            Action::ShowProperties {
                path: cloud.clone(),
            },
            Action::UnlockFile {
                path: cloud.clone(),
            },
            Action::MoveTo {
                paths: vec![cloud.clone()],
                dest: PathBuf::from(r"C:\Temp"),
            },
        ] {
            assert_eq!(
                direct_cloud_action_paths(&action),
                vec![cloud.clone()],
                "{action:?}"
            );
        }
    }

    #[test]
    fn cloud_selection_actions_share_the_local_operation_guard() {
        let cloud = PathBuf::from("::{ZENFILE-CLOUD}:mock/readme.txt");
        let selected = vec![cloud.clone()];
        for action in [
            Action::CopySel { leaf: 1 },
            Action::CutSel { leaf: 1 },
            Action::DeleteSel { leaf: 1 },
            Action::RenameStart {
                leaf: 1,
                path: None,
            },
            Action::RenameStart {
                leaf: 1,
                path: Some(cloud.clone()),
            },
            Action::Rename {
                leaf: 1,
                new_name: "renamed.txt".into(),
            },
            Action::OpenWithCurrent { leaf: 1 },
        ] {
            assert_eq!(
                selection_cloud_action_paths(&action, &selected),
                vec![cloud.clone()],
                "{action:?}"
            );
        }
    }

    #[test]
    fn cloud_navigation_actions_are_not_classified_as_local_operations() {
        let cloud = PathBuf::from("::{ZENFILE-CLOUD}:mock/docs");
        for action in [
            Action::Navigate {
                leaf: 1,
                path: cloud.clone(),
            },
            Action::NewTab {
                leaf: 1,
                path: Some(cloud.clone()),
            },
            Action::NewWindow {
                path: Some(cloud.clone()),
            },
            Action::Refresh { leaf: 1 },
        ] {
            assert!(direct_cloud_action_paths(&action).is_empty(), "{action:?}");
        }
    }
}
