//! Owner-side check of the executor delta against the original, possibly
//! dirty, source checkout. No fetch, checkout, index update or three-way merge.
use crate::{
    git_version::{executable_at, git, state},
    input_patch::{preview_at, working_file},
    prepare::native_path,
};
use anyhow::{Context, Result, ensure};
use hmesh_core::input_patch::{InputPatch, MAX_BYTES, validate_paths};
use std::{fs, path::Path};

fn paths(exe: &Path, root: &Path, scratch: &Path, draft: &str) -> Result<Vec<String>> {
    let stat = git(
        exe,
        root,
        &["apply", "--numstat", "-z", "--", draft],
        scratch,
    )?;
    let mut changed = Vec::new();
    for row in std::str::from_utf8(&stat)?.split_terminator('\0') {
        let mut parts = row.splitn(3, '\t');
        for _ in 0..2 {
            parts
                .next()
                .context("malformed workspace delta")?
                .parse::<usize>()
                .context("binary workspace output is not supported")?;
        }
        changed.push(parts.next().context("missing output path")?.to_owned());
    }
    validate_paths(&changed)?;
    let summary = git(exe, root, &["apply", "--summary", "--", draft], scratch)?;
    for row in std::str::from_utf8(&summary)?.lines() {
        ensure!(
            [
                " create mode 100644 ",
                " delete mode 100644 ",
                " delete mode 100755 "
            ]
            .iter()
            .any(|prefix| row
                .strip_prefix(prefix)
                .is_some_and(|name| changed.iter().any(|p| p == name))),
            "workspace output contains a rename, link or unsupported mode change"
        );
    }
    Ok(changed)
}

pub struct ReturnPlan<'a> {
    pub root: &'a Path,
    pub configured_git: Option<&'a Path>,
    pub commit: &'a str,
    pub input: Option<&'a InputPatch>,
    pub delta: &'a str,
}
impl ReturnPlan<'_> {
    /// Call again under the local lease fence on confirmation. A branch
    /// change, even to the same commit, invalidates the owner's review.
    pub fn check(
        &self,
        apply_on: Option<&Option<String>>,
    ) -> Result<(Option<String>, Vec<String>)> {
        let tmp = tempfile::tempdir()?;
        let scratch = tmp.path();
        let exe = executable_at(self.configured_git)?;
        let root = self.root;
        let observed = state(&exe, root, scratch)?;
        ensure!(
            observed.commit == self.commit && apply_on.is_none_or(|b| b == &observed.branch),
            "workspace conflict: source HEAD changed"
        );
        if let Some(input) = self.input {
            let (current, _) = preview_at(root, self.configured_git, input.paths.clone())
                .context("workspace conflict: frozen input is no longer available")?;
            ensure!(
                current == *input,
                "workspace conflict: frozen input changed"
            );
        }
        ensure!(
            self.delta.len() <= MAX_BYTES && !self.delta.contains('\0'),
            "invalid workspace output"
        );
        if self.delta.is_empty() {
            ensure!(apply_on.is_none(), "no workspace changes to apply");
            return Ok((observed.branch, vec![]));
        }
        let path = native_path(&scratch.join("output.patch"));
        fs::write(&path, self.delta)?;
        let draft = path.to_str().context("invalid temporary path")?;
        let changed = paths(&exe, root, scratch, draft)?;
        let mut args = vec![
            "status",
            "--porcelain=v1",
            "--ignored",
            "--untracked-files=all",
            "--",
        ];
        let mut literals = Vec::new();
        for name in &changed {
            working_file(root, name)?;
            if !self.input.is_some_and(|p| p.paths.contains(name)) {
                literals.push(format!(":(literal){name}"));
            }
        }
        if !literals.is_empty() {
            args.extend(literals.iter().map(String::as_str));
            ensure!(
                git(&exe, root, &args, scratch)?.is_empty(),
                "workspace conflict: output overlaps local changes"
            );
        }
        git(
            &exe,
            root,
            &["apply", "--check", "--whitespace=nowarn", "--", draft],
            scratch,
        )
        .context("workspace conflict: output does not apply cleanly")?;
        if apply_on.is_some() {
            git(
                &exe,
                root,
                &["apply", "--whitespace=nowarn", "--", draft],
                scratch,
            )
            .context("workspace output could not be applied")?;
        }
        Ok((observed.branch, changed))
    }
}
