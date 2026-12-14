//! Read selected tracked text changes and apply the same diff in a managed worktree.
use crate::{
    git_version::{executable_at, git, state},
    prepare::native_path,
};
use anyhow::{Context, Result, bail, ensure};
use hmesh_core::{
    AgentConfig,
    input_patch::{InputPatch, MAX_BYTES, validate_paths},
};
use std::{
    collections::BTreeSet,
    fs,
    io::{Read, Write},
    path::Path,
};

pub fn preview(config: &AgentConfig, paths: Vec<String>) -> Result<(InputPatch, Vec<u8>)> {
    preview_at(
        &config.project.root,
        config.project.git_executable.as_deref(),
        paths,
    )
}

pub fn preview_at(
    root: &Path,
    configured_git: Option<&Path>,
    mut paths: Vec<String>,
) -> Result<(InputPatch, Vec<u8>)> {
    validate_paths(&paths)?;
    paths.sort();
    let scratch = tempfile::tempdir()?;
    let git_exe = executable_at(configured_git)?;
    let base = state(&git_exe, root, scratch.path())?.commit;
    check_base(&git_exe, root, &base, &paths, scratch.path())?;
    let renames = git(
        &git_exe,
        root,
        &[
            "diff",
            "--cached",
            "--find-renames",
            "--diff-filter=R",
            "--name-status",
            "-z",
            &base,
            "--",
        ],
        scratch.path(),
    )?;
    let renames: Vec<_> = std::str::from_utf8(&renames)?
        .split_terminator('\0')
        .collect();
    ensure!(
        renames.len().is_multiple_of(3)
            && !renames.chunks_exact(3).any(|entry| paths
                .iter()
                .any(|path| path == entry[1] || path == entry[2])),
        "Git input cannot include a staged rename"
    );
    for path in &paths {
        if working_file(root, path)? {
            let mut bytes = Vec::new();
            fs::File::open(root.join(path))?
                .take((MAX_BYTES + 1) as u64)
                .read_to_end(&mut bytes)?;
            check_text(&bytes)?;
        }
    }
    let bytes = diff(&git_exe, root, &base, &paths, scratch.path())?;
    let patch = InputPatch {
        base_commit: base,
        paths,
        sha256: hmesh_security::sha256_hex(&bytes),
        size_bytes: bytes.len(),
    };
    patch.validate()?;
    let (_, deleted) = check_patch(&git_exe, root, &patch, &bytes, scratch.path())?;
    for path in &patch.paths {
        ensure!(
            working_file(root, path)? != deleted.contains(path),
            "the Git index and working tree disagree about a selected deletion"
        );
    }
    ensure!(
        state(&git_exe, root, scratch.path())?.commit == patch.base_commit,
        "source HEAD changed while preparing Git input"
    );
    Ok((patch, bytes))
}

fn check_text(bytes: &[u8]) -> Result<()> {
    ensure!(
        bytes.len() <= MAX_BYTES && !bytes.contains(&0) && std::str::from_utf8(bytes).is_ok(),
        "Git input requires bounded UTF-8 text"
    );
    Ok(())
}

pub(crate) fn working_file(root: &Path, name: &str) -> Result<bool> {
    let mut current = root.to_path_buf();
    let mut components = Path::new(name).components().peekable();
    while let Some(part) = components.next() {
        current.push(part);
        let kind = match fs::symlink_metadata(&current) {
            Ok(info) => info.file_type(),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(false),
            Err(error) => return Err(error.into()),
        };
        ensure!(
            if components.peek().is_some() {
                kind.is_dir()
            } else {
                kind.is_file()
            },
            "Git input must use regular files without directory aliases or symlinks"
        );
    }
    Ok(true)
}

fn diff(
    executable: &Path,
    root: &Path,
    base: &str,
    paths: &[String],
    scratch: &Path,
) -> Result<Vec<u8>> {
    let literals: Vec<_> = paths
        .iter()
        .map(|path| format!(":(literal){path}"))
        .collect();
    let mut args = vec![
        "diff",
        "--no-ext-diff",
        "--no-textconv",
        "--no-renames",
        "--no-color",
        "--full-index",
        "--src-prefix=a/",
        "--dst-prefix=b/",
        "--no-indent-heuristic",
        "--diff-algorithm=myers",
        "--unified=3",
        "--inter-hunk-context=0",
        base,
        "--",
    ];
    args.extend(literals.iter().map(String::as_str));
    git(executable, root, &args, scratch)
}

fn check_base(
    executable: &Path,
    root: &Path,
    base: &str,
    paths: &[String],
    scratch: &Path,
) -> Result<()> {
    let literals: Vec<_> = paths
        .iter()
        .map(|path| format!(":(literal){path}"))
        .collect();
    let mut args = vec!["ls-tree", "-z", "--full-tree", base, "--"];
    args.extend(literals.iter().map(String::as_str));
    let tree = git(executable, root, &args, scratch)?;
    let mut tracked = BTreeSet::new();
    for entry in std::str::from_utf8(&tree)?.split_terminator('\0') {
        let (mode, path) = entry.split_once('\t').context("invalid Git tree entry")?;
        ensure!(
            mode.starts_with("100644 blob ") || mode.starts_with("100755 blob "),
            "Git input path is not a regular tracked file at the base commit"
        );
        tracked.insert(path);
    }
    ensure!(
        tracked == paths.iter().map(String::as_str).collect(),
        "Git input includes a path not tracked at the base commit"
    );
    for path in paths {
        check_text(&git(
            executable,
            root,
            &["cat-file", "blob", &format!("{base}:{path}")],
            scratch,
        )?)?;
    }
    Ok(())
}

pub fn check_bytes(patch: &InputPatch, bytes: &[u8]) -> Result<()> {
    patch.validate()?;
    ensure!(
        bytes.len() == patch.size_bytes && hmesh_security::sha256_hex(bytes) == patch.sha256,
        "Git input differs from the approved size or SHA-256"
    );
    check_text(bytes)
}

fn check_patch(
    executable: &Path,
    root: &Path,
    patch: &InputPatch,
    bytes: &[u8],
    scratch: &Path,
) -> Result<(tempfile::TempPath, BTreeSet<String>)> {
    check_bytes(patch, bytes)?;
    let mut file = tempfile::Builder::new()
        .prefix("input-")
        .suffix(".patch")
        .tempfile_in(scratch)?;
    file.write_all(bytes)?;
    let draft = file.into_temp_path();
    let path = native_path(&draft);
    let name = path.to_str().context("invalid Git input path")?;
    let stat = git(
        executable,
        root,
        &["apply", "--numstat", "-z", "--", name],
        scratch,
    )?;
    let mut changed = BTreeSet::new();
    for entry in std::str::from_utf8(&stat)?.split_terminator('\0') {
        let mut columns = entry.splitn(3, '\t');
        let valid_counts = columns
            .by_ref()
            .take(2)
            .filter(|column| column.parse::<usize>().is_ok())
            .count()
            == 2;
        ensure!(
            valid_counts && columns.next().is_some_and(|name| changed.insert(name)),
            "Git input includes an unsupported binary, rename or duplicate file"
        );
    }
    ensure!(
        changed == patch.paths.iter().map(String::as_str).collect(),
        "Git input diff does not match the selected files"
    );
    let summary = git(
        executable,
        root,
        &["apply", "--summary", "--", name],
        scratch,
    )?;
    let mut deleted = BTreeSet::new();
    for line in std::str::from_utf8(&summary)?.lines() {
        let Some(name) = line
            .strip_prefix(" delete mode 100644 ")
            .or_else(|| line.strip_prefix(" delete mode 100755 "))
        else {
            bail!("Git input changes file types, modes, or tracked names");
        };
        deleted.insert(name.to_owned());
    }
    Ok((draft, deleted))
}

pub(crate) fn apply(
    executable: &Path,
    root: &Path,
    patch: &InputPatch,
    bytes: &[u8],
    scratch: &Path,
) -> Result<()> {
    check_base(executable, root, &patch.base_commit, &patch.paths, scratch)?;
    let (draft, _) = check_patch(executable, root, patch, bytes, scratch)?;
    let path = native_path(&draft);
    let name = path.to_str().context("invalid Git input path")?;
    git(
        executable,
        root,
        &[
            "apply",
            "--check",
            "--index",
            "--whitespace=nowarn",
            "--",
            name,
        ],
        scratch,
    )
    .context("Git input does not apply to the clean pinned worktree")?;
    git(
        executable,
        root,
        &["apply", "--index", "--whitespace=nowarn", "--", name],
        scratch,
    )?;
    check_applied(executable, root, patch, scratch)
}

pub(crate) fn check_applied(
    executable: &Path,
    root: &Path,
    patch: &InputPatch,
    scratch: &Path,
) -> Result<()> {
    ensure!(
        git(
            executable,
            root,
            &["ls-files", "--others", "--exclude-standard", "-z"],
            scratch
        )?
        .is_empty(),
        "prepared worktree contains untracked files"
    );
    let changed = git(
        executable,
        root,
        &[
            "diff",
            "--name-only",
            "--no-renames",
            "-z",
            &patch.base_commit,
            "--",
        ],
        scratch,
    )?;
    let changed: BTreeSet<_> = std::str::from_utf8(&changed)?
        .split_terminator('\0')
        .collect();
    ensure!(
        changed == patch.paths.iter().map(String::as_str).collect(),
        "prepared worktree changes do not match the approved Git input paths"
    );
    check_bytes(
        patch,
        &diff(executable, root, &patch.base_commit, &patch.paths, scratch)?,
    )
}
