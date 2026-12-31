use crate::{
    NoticeFiles, NoticeOrigin, NoticeRecord, PackageIdentity, Result, check_relative_path,
    names::{is_licenses_directory, is_notice_path, manifest_reference, resolve_path},
    source::{is_git_revision, strip_output_newline},
};
use cargo_metadata::Package;
use cargo_util_schemas::manifest::{InheritableField, TomlManifest};
use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    path::{Path, PathBuf},
    process::Command,
};

/// Read notices directly from the immutable commit selected in Cargo.lock.
pub(crate) fn collect(
    metadata: &Package,
    identity: &PackageIdentity,
    files: &mut NoticeFiles,
) -> Result<Vec<NoticeRecord>> {
    let revision = identity
        .source
        .strip_prefix("git+")
        .and_then(|source| source.rsplit_once('#').map(|(_, revision)| revision))
        .filter(|revision| is_git_revision(revision))
        .ok_or("Git notice requires a full locked commit ID")?;
    let directory = metadata
        .manifest_path
        .as_std_path()
        .parent()
        .ok_or("Missing Git package directory")?;
    let mut tree = GitTree::read(&directory.canonicalize()?, revision)?;
    // Preserve Cargo's logical package directory for workspace inheritance.
    let logical_directory = checkout_relative_path(directory, &tree.repositories[0])?;
    let ResolvedPath::Directory(directory) = tree.resolve(&logical_directory)? else {
        return Err("Expected a Git package directory".into());
    };
    let manifest = tree.manifest(&join_path(&logical_directory, "Cargo.toml"))?;
    let package = manifest
        .package()
        .ok_or("Git commit has no package manifest")?;
    if package.name.as_ref().map(AsRef::as_ref) != Some(identity.name.as_str()) {
        return Err("Git commit does not contain the locked package".into());
    }
    let inherited_version = package
        .version
        .as_ref()
        .is_some_and(InheritableField::is_inherited);
    let inherited_edition = package
        .edition
        .as_ref()
        .is_some_and(InheritableField::is_inherited);
    let edition = metadata.edition.to_string();
    let version = match &package.version {
        Some(InheritableField::Value(version)) => version.to_string(),
        Some(InheritableField::Inherit(_)) => metadata.version.to_string(),
        None => "0.0.0".to_owned(),
    };
    if version != identity.version {
        return Err("Git commit does not contain the locked package version".into());
    }
    let inherited_license_path =
        if matches!(package.license_file, Some(InheritableField::Inherit(_))) {
            let path = metadata
                .license_file
                .as_ref()
                .ok_or("Cargo metadata is missing an inherited Git license-file")?
                .as_str();
            Some(resolve_path(&logical_directory, &manifest_reference(path))?)
        } else {
            None
        };
    // Cargo can skip semantically invalid ancestor manifests. Match inherited
    // fields against its effective package metadata to narrow workspace candidates.
    let matches_workspace = |directory: &str, document: &TomlManifest| {
        let values = document
            .workspace
            .as_ref()
            .and_then(|workspace| workspace.package.as_ref());
        (!inherited_version
            || values.and_then(|values| values.version.as_ref()) == Some(&metadata.version))
            && (!inherited_edition
                || values.and_then(|values| values.edition.as_deref()) == Some(edition.as_str()))
            && inherited_license_path.as_deref().is_none_or(|expected| {
                values
                    .and_then(|values| values.license_file.as_deref())
                    .is_some_and(|path| {
                        !path.chars().any(char::is_control)
                            && resolve_path(directory, &manifest_reference(path))
                                .is_ok_and(|path| path == expected)
                    })
            })
    };
    let workspaces = tree.workspaces(&logical_directory, &manifest, matches_workspace)?;
    if (inherited_version || inherited_edition || inherited_license_path.is_some())
        && workspaces.is_empty()
    {
        return Err("Git workspace inheritance differs from Cargo metadata".into());
    }
    // Cargo normalizes inherited workspace paths before resolving them.
    let license = match &package.license_file {
        Some(InheritableField::Value(path)) => {
            let path = manifest_reference(path);
            let path = path.as_ref();
            if path.is_empty() || path.starts_with('/') {
                return Err(format!("Invalid Git license-file path: {path:?}").into());
            }
            let alias = resolve_path(&logical_directory, path);
            let reference = join_path(&logical_directory, path);
            if alias.as_ref().is_ok_and(|alias| alias == &reference) {
                Some(reference)
            } else {
                // Parent traversal after a directory symlink may select a file
                // even when lexical normalization would escape the source tree.
                let original = tree.file_path(&reference)?;
                Some(match alias {
                    Ok(alias) if tree.file_path(&alias).is_ok_and(|path| path == original) => alias,
                    _ => original,
                })
            }
        }
        _ => inherited_license_path,
    };
    tree.mount_submodules_below(&directory)?;
    // Include nested notices for the package, submodules included, and direct
    // notices for its ancestors and matching workspaces.
    let mut scopes = BTreeSet::new();
    for ancestor in ancestors(&directory)
        .chain(ancestors(&logical_directory).skip(1))
        .chain(workspaces.iter().map(String::as_str))
    {
        let ResolvedPath::Directory(path) = tree.resolve(ancestor)? else {
            return Err("Expected a Git notice directory".into());
        };
        scopes.insert(path);
    }
    let mut selected = BTreeMap::new();
    let mut notice_links = Vec::new();
    for (path, entry) in &tree.entries {
        let in_scope = |matches_path: fn(&str, bool) -> bool| {
            scopes.iter().any(|scope| {
                relative_to(path, scope).is_some_and(|path| matches_path(path, scope == &directory))
            })
        };
        if !in_scope(is_notice_path) {
            continue;
        }
        if entry.is_file() {
            selected.insert(path.clone(), path.clone());
        } else if matches!(entry.mode.as_str(), "120000" | "160000") {
            let include_directory = in_scope(is_licenses_directory);
            if entry.mode == "120000" || include_directory {
                notice_links.push((path.clone(), include_directory));
            }
        }
    }
    for (path, include_directory) in notice_links {
        tree.select_notice_link(path, include_directory, &mut selected)?;
    }
    if let Some(path) = &license {
        selected.insert(path.clone(), tree.file_path(path)?);
    }
    let mut notices = Vec::new();
    // Notices of bundled code in subdirectories do not cover the package itself.
    let mut has_own_notice = false;
    for (path, original) in selected {
        check_relative_path(&path)?;
        let contents = tree.read_blob(&tree.entries[&original])?;
        if contents.is_empty() {
            if license.as_deref() == Some(path.as_str()) {
                return Err(format!("Empty Git license-file: {path}").into());
            }
            continue;
        }
        has_own_notice |= license.as_deref() == Some(path.as_str())
            || scopes.iter().any(|scope| {
                relative_to(&path, scope).is_some_and(|path| is_notice_path(path, false))
            });
        let output = format!("git/{revision}/{path}");
        files.entry(output.clone()).or_insert(contents);
        notices.push(NoticeRecord {
            path: output,
            origin: NoticeOrigin::GitFile { path: original },
        });
    }
    Ok(if has_own_notice { notices } else { Vec::new() })
}

struct GitTree {
    repositories: Vec<PathBuf>,
    entries: BTreeMap<String, TreeEntry>,
}

struct TreeEntry {
    mode: String,
    object: String,
    repository: usize,
}

enum ResolvedPath {
    File(String),
    Directory(String),
}

impl TreeEntry {
    fn is_file(&self) -> bool {
        matches!(self.mode.as_str(), "100644" | "100755")
    }
}

impl GitTree {
    fn read(directory: &Path, revision: &str) -> Result<Self> {
        let root = rev_parse_path(directory, "--show-toplevel")?.ok_or("Missing Git worktree")?;
        let mut repositories = vec![root];
        while let Some(child) = repositories.last() {
            let Some(parent) = rev_parse_path(child, "--show-superproject-working-tree")? else {
                break;
            };
            if child == &parent || !child.starts_with(&parent) {
                return Err("Invalid Git superproject path".into());
            }
            repositories.push(parent);
        }
        repositories.reverse();
        let mut entries = BTreeMap::<String, TreeEntry>::new();
        for (repository, root) in repositories.iter().enumerate() {
            let prefix = relative_path(root, &repositories[0])?;
            let revision = if prefix.is_empty() {
                revision
            } else {
                &entries
                    .get(&prefix)
                    .filter(|entry| entry.mode == "160000" && entry.repository == repository - 1)
                    .ok_or("Git submodule is absent from the locked superproject commit")?
                    .object
            };
            entries.extend(Self::read_entries(root, revision, &prefix, repository)?);
        }
        Ok(Self {
            repositories,
            entries,
        })
    }

    fn read_entries(
        root: &Path,
        revision: &str,
        prefix: &str,
        repository: usize,
    ) -> Result<BTreeMap<String, TreeEntry>> {
        let kind = run_git(root, &["cat-file", "-t", revision])?;
        if strip_output_newline(std::str::from_utf8(&kind)?) != "commit" {
            return Err("Locked Git revision is not a commit".into());
        }
        let output = run_git(
            root,
            &["ls-tree", "-r", "-t", "-z", "--full-tree", revision],
        )?;
        let mut entries = BTreeMap::new();
        for record in output
            .split(|byte| *byte == 0)
            .filter(|record| !record.is_empty())
        {
            let tab = record
                .iter()
                .position(|byte| *byte == b'\t')
                .ok_or("Invalid Git tree entry")?;
            let Ok(path) = std::str::from_utf8(&record[tab + 1..]) else {
                continue;
            };
            let mut header = std::str::from_utf8(&record[..tab])?.split_ascii_whitespace();
            let mode = header.next().ok_or("Invalid Git tree entry")?;
            let object = header.nth(1).ok_or("Invalid Git tree entry")?;
            entries.insert(
                join_path(prefix, path),
                TreeEntry {
                    mode: mode.to_owned(),
                    object: object.to_owned(),
                    repository,
                },
            );
        }
        Ok(entries)
    }

    fn mount_submodule(&mut self, path: &str) -> Result<()> {
        let root = self.repositories[0].join(path);
        if self.repositories.contains(&root) {
            return Ok(());
        }
        if rev_parse_path(&root, "--show-toplevel")? != Some(root.canonicalize()?) {
            return Err(format!("Missing Git submodule checkout: {path}").into());
        }
        let revision = &self.entries[path].object;
        let entries = Self::read_entries(&root, revision, path, self.repositories.len())?;
        self.entries.extend(entries);
        self.repositories.push(root);
        Ok(())
    }

    /// Cargo checks out submodules recursively, except those with `update = none`.
    fn mount_submodules_below(&mut self, directory: &str) -> Result<()> {
        while let Some(path) = self.entries.iter().find_map(|(path, entry)| {
            let root = self.repositories[0].join(path);
            (entry.mode == "160000"
                && relative_to(path, directory).is_some()
                && !self.repositories.contains(&root)
                && root.join(".git").exists())
            .then(|| path.clone())
        }) {
            self.mount_submodule(&path)?;
        }
        Ok(())
    }

    fn resolve(&mut self, path: &str) -> Result<ResolvedPath> {
        let mut pending: VecDeque<String> = path.split('/').map(str::to_owned).collect();
        let mut resolved = Vec::new();
        let mut links = 0;
        while let Some(part) = pending.pop_front() {
            match part.as_str() {
                "" | "." => continue,
                ".." => {
                    resolved
                        .pop()
                        .ok_or_else(|| format!("Git path escapes the locked tree: {path}"))?;
                    continue;
                }
                _ => resolved.push(part),
            }
            let current = resolved.join("/");
            check_relative_path(&current)?;
            let entry = self.entries.get(&current).ok_or_else(|| {
                format!("Missing Git path in locked tree: {current} (from {path})")
            })?;
            match entry.mode.as_str() {
                "120000" => {
                    links += 1;
                    if links > 40 {
                        return Err(
                            format!("Too many Git notice symlink resolutions: {path}").into()
                        );
                    }
                    let target = self.read_blob(entry)?;
                    let target = std::str::from_utf8(&target)?;
                    if target.is_empty() || target.starts_with('/') || target.contains(['\\', ':'])
                    {
                        return Err(format!("Unsafe Git notice symlink: {current}").into());
                    }
                    resolved.pop();
                    for part in target.rsplit('/') {
                        pending.push_front(part.to_owned());
                    }
                }
                _ if pending.is_empty() && entry.is_file() => {
                    return Ok(ResolvedPath::File(current));
                }
                "040000" => {}
                "160000" => self.mount_submodule(&current)?,
                _ => return Err(format!("Expected ordinary Git file: {path}").into()),
            }
        }
        Ok(ResolvedPath::Directory(resolved.join("/")))
    }

    fn file_path(&mut self, path: &str) -> Result<String> {
        match self.resolve(path)? {
            ResolvedPath::File(path) => Ok(path),
            ResolvedPath::Directory(_) => Err(format!("Expected ordinary Git file: {path}").into()),
        }
    }

    fn select_notice_link(
        &mut self,
        path: String,
        include_directory: bool,
        selected: &mut BTreeMap<String, String>,
    ) -> Result<()> {
        let directory = match self.resolve(&path)? {
            ResolvedPath::File(original) => {
                selected.insert(path, original);
                return Ok(());
            }
            ResolvedPath::Directory(directory) => directory,
        };
        // REUSE stores individual license documents directly under LICENSES.
        // Follow a directory symlink or gitlink without recursively discovering other trees.
        if !include_directory {
            return Ok(());
        }
        let children: Vec<_> = self
            .entries
            .iter()
            .filter_map(|(candidate, entry)| {
                let name = relative_to(candidate, &directory)?;
                (!name.contains('/')
                    && is_notice_path(&join_path("LICENSES", name), false)
                    && (entry.is_file() || entry.mode == "120000"))
                    .then(|| join_path(&path, name))
            })
            .collect();
        for child in children {
            if let ResolvedPath::File(original) = self.resolve(&child)? {
                selected.insert(child, original);
            }
        }
        Ok(())
    }

    fn read_blob(&self, entry: &TreeEntry) -> Result<Vec<u8>> {
        run_git(
            &self.repositories[entry.repository],
            &["cat-file", "blob", &entry.object],
        )
    }

    fn manifest(&mut self, path: &str) -> Result<TomlManifest> {
        let path = self.file_path(path)?;
        let document: TomlManifest = toml::from_slice(&self.read_blob(&self.entries[&path])?)
            .map_err(|_| "Invalid Git manifest in locked commit")?;
        if document.workspace.is_some()
            && document
                .package()
                .is_some_and(|package| package.workspace.is_some())
        {
            return Err(
                "Git manifest cannot declare both [workspace] and package.workspace".into(),
            );
        }
        Ok(document)
    }

    fn workspaces(
        &mut self,
        directory: &str,
        manifest: &TomlManifest,
        matches_workspace: impl Fn(&str, &TomlManifest) -> bool,
    ) -> Result<BTreeSet<String>> {
        let mut workspaces = BTreeSet::new();
        if manifest.workspace.is_some() {
            if matches_workspace(directory, manifest) {
                workspaces.insert(directory.to_owned());
            }
            return Ok(workspaces);
        }
        if let Some(path) = manifest
            .package()
            .and_then(|package| package.workspace.as_ref())
        {
            let path = workspace_manifest_path(directory, path)?;
            let document = self.manifest(&path)?;
            if document.workspace.is_none() {
                return Err("Missing Git workspace manifest in locked commit".into());
            }
            let root = parent_directory(&path);
            if matches_workspace(root, &document) {
                workspaces.insert(root.to_owned());
            }
            return Ok(workspaces);
        }
        for ancestor in ancestors(directory).skip(1) {
            // Cargo can discover the package despite unusable ancestor manifests.
            let Ok(document) = self.manifest(&join_path(ancestor, "Cargo.toml")) else {
                continue;
            };
            if document.workspace.is_some() && matches_workspace(ancestor, &document) {
                workspaces.insert(ancestor.to_owned());
            }
            // Cargo metadata does not identify a Git dependency's workspace root.
            // Include notices from every matching implicit workspace candidate.
            if let Some(reference) = document
                .package()
                .and_then(|package| package.workspace.as_ref())
                .and_then(|path| workspace_manifest_path(ancestor, path).ok())
            {
                let Ok(document) = self.manifest(&reference) else {
                    continue;
                };
                let root = parent_directory(&reference);
                if document.workspace.is_some() && matches_workspace(root, &document) {
                    workspaces.insert(root.to_owned());
                }
            }
        }
        Ok(workspaces)
    }
}

fn rev_parse_path(directory: &Path, argument: &str) -> Result<Option<PathBuf>> {
    let output = run_git(directory, &["rev-parse", argument])?;
    let path = strip_output_newline(std::str::from_utf8(&output)?);
    if path.is_empty() {
        Ok(None)
    } else {
        Ok(Some(PathBuf::from(path).canonicalize()?))
    }
}

fn relative_path(path: &Path, root: &Path) -> Result<String> {
    Ok(path
        .strip_prefix(root)?
        .iter()
        .map(|part| part.to_str().ok_or("Non-UTF-8 Git package path"))
        .collect::<std::result::Result<Vec<_>, _>>()?
        .join("/"))
}

fn checkout_relative_path(directory: &Path, root: &Path) -> Result<String> {
    if directory.starts_with(root) {
        return relative_path(directory, root);
    }
    // The Cargo cache itself may be accessed through a symlink. Resolve only
    // the checkout prefix so that links within the source tree stay intact.
    let checkout = directory
        .ancestors()
        .filter(|ancestor| ancestor.canonicalize().is_ok_and(|path| path == root))
        .last()
        .ok_or("Git package path is outside its checkout")?;
    relative_path(directory, checkout)
}

fn run_git(directory: &Path, args: &[&str]) -> Result<Vec<u8>> {
    // Cargo builds from its cache whoever owns it, such as a restored CI cache.
    // Without ownership checks, an enclosing repository must not start a program.
    // Callers such as Git hooks can export variables that select another repository.
    let output = Command::new("git")
        .arg("--no-replace-objects")
        .args(["-c", "safe.directory=*", "-c", "core.fsmonitor=false"])
        .arg("-C")
        .arg(directory)
        .args(args)
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_COMMON_DIR")
        .env_remove("GIT_INDEX_FILE")
        .env_remove("GIT_OBJECT_DIRECTORY")
        .env("GIT_NO_LAZY_FETCH", "1")
        .env("GIT_TERMINAL_PROMPT", "0")
        .output()
        .map_err(|error| format!("Cannot run git, required for Git dependencies: {error}"))?;
    if !output.status.success() {
        return Err(format!("Git {} failed in {}", args[0], directory.display()).into());
    }
    Ok(output.stdout)
}

fn workspace_manifest_path(directory: &str, path: &str) -> Result<String> {
    resolve_path(
        directory,
        &join_path(&manifest_reference(path), "Cargo.toml"),
    )
}

fn parent_directory(path: &str) -> &str {
    path.rsplit_once('/').map_or("", |(directory, _)| directory)
}

fn ancestors(directory: &str) -> impl Iterator<Item = &str> {
    std::iter::successors(Some(directory), |directory| {
        (!directory.is_empty()).then(|| parent_directory(directory))
    })
}

fn join_path(directory: &str, path: &str) -> String {
    if directory.is_empty() {
        path.to_owned()
    } else {
        format!("{directory}/{path}")
    }
}

fn relative_to<'a>(path: &'a str, directory: &str) -> Option<&'a str> {
    if directory.is_empty() {
        Some(path)
    } else {
        path.strip_prefix(directory)?.strip_prefix('/')
    }
}
