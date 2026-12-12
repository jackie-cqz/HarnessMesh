//! Observe the owner-registered Windows SDK under the recipe's launch conditions.
use crate::prepare::native_path;
use hmesh_core::{
    AgentConfig, ErrorCode, MeshError, Result, TaskSubmit,
    executor_capability::{ToolchainEvidence, ToolchainRequirement},
    test_recipe::TestRecipe,
};
use std::path::{Path, PathBuf};

pub struct SdkObservation {
    pub evidence: ToolchainEvidence,
    pub root: PathBuf,
    pub resource_compiler: PathBuf,
}

fn unavailable() -> MeshError {
    MeshError::new(
        ErrorCode::AgentUnavailable,
        "the registered Windows SDK did not satisfy the executable capability check",
    )
}

pub fn check_project(task: &TaskSubmit, config: &AgentConfig) -> Result<()> {
    let Some(network) = &task.network else {
        return Ok(());
    };
    let query = &network.selection.query;
    if config.project.logical_ref.as_deref() != Some(query.project_ref.as_str())
        || config.agent.project_id != task.project_id
    {
        return Err(MeshError::new(
            ErrorCode::PermissionDenied,
            "the selected logical project is no longer assigned to this Agent",
        ));
    }
    if query
        .requirements
        .os
        .as_deref()
        .is_some_and(|os| os != std::env::consts::OS)
    {
        return Err(MeshError::new(
            ErrorCode::AgentUnavailable,
            "the executor operating system differs from the selected requirement",
        ));
    }
    Ok(())
}

pub fn observe_task(
    task: &TaskSubmit,
    config: &AgentConfig,
    recipe: &TestRecipe,
) -> Result<Option<SdkObservation>> {
    check_project(task, config)?;
    let Some(selection) = task.network.as_ref().map(|network| &network.selection) else {
        return Ok(None);
    };
    let Some(requirement) = &selection.query.requirements.toolchain else {
        return Ok(None);
    };
    let observed = observe(recipe, &config.project.root, requirement)?;
    if selection.toolchain_sha256.as_deref() != Some(observed.evidence.fingerprint_sha256.as_str())
    {
        return Err(MeshError::new(
            ErrorCode::TaskConflict,
            "the required toolchain changed after the candidate was selected",
        ));
    }
    Ok(Some(observed))
}

pub fn observe(
    recipe: &TestRecipe,
    project: &Path,
    requirement: &ToolchainRequirement,
) -> Result<SdkObservation> {
    if !cfg!(windows) {
        return Err(unavailable());
    }
    let required_version = requirement.windows_sdk_version()?;
    let probe = recipe.toolchain_probe.as_ref().ok_or_else(unavailable)?;
    if probe.requirement().windows_sdk_version()? != required_version {
        return Err(unavailable());
    }
    use std::fs;
    let arch = match std::env::consts::ARCH {
        "x86_64" => "x64",
        "aarch64" => "arm64",
        "x86" => "x86",
        _ => return Err(unavailable()),
    };
    let root = fs::canonicalize(&probe.sdk_root).map_err(|_| unavailable())?;
    if root.starts_with(fs::canonicalize(project).map_err(|_| unavailable())?) {
        return Err(unavailable());
    }
    let resolve = |path: PathBuf| {
        let file = fs::canonicalize(root.join(path)).map_err(|_| unavailable())?;
        if file.starts_with(&root) && file.is_file() {
            Ok(file)
        } else {
            Err(unavailable())
        }
    };
    let include = Path::new("Include").join(&required_version);
    let compiler = resolve(
        Path::new("bin")
            .join(&required_version)
            .join(arch)
            .join("rc.exe"),
    )?;
    let header = resolve(include.join("um").join("winresrc.h"))?;
    let library = resolve(
        Path::new("Lib")
            .join(&required_version)
            .join("um")
            .join(arch)
            .join("Kernel32.Lib"),
    )?;
    const MAX_SDK_FILE_BYTES: u64 = 64 * 1024 * 1024;
    let files = [compiler.as_path(), header.as_path(), library.as_path()];
    let digests = files
        .into_iter()
        .map(|file| {
            hmesh_security::file_sha256(file, MAX_SDK_FILE_BYTES).map_err(|_| unavailable())
        })
        .collect::<Result<Vec<_>>>()?;
    compile_sentinel(&compiler, &root.join(include)).map_err(|_| unavailable())?;
    let fingerprint =
        serde_json::to_vec(&(&required_version, arch, digests)).map_err(|_| unavailable())?;
    Ok(SdkObservation {
        evidence: ToolchainEvidence {
            key: requirement.key.clone(),
            version: required_version,
            target_arch: arch.into(),
            fingerprint_sha256: hmesh_security::sha256_hex(&fingerprint),
        },
        root: native_path(&root),
        resource_compiler: native_path(&compiler),
    })
}

fn compile_sentinel(compiler: &Path, include: &Path) -> anyhow::Result<()> {
    use anyhow::{bail, ensure};
    use std::{
        fs,
        process::{Command, Stdio},
        thread,
        time::{Duration, Instant},
    };
    // The input, command, and arguments are fixed. The compiler reads no
    // project content, and its SDK path and output never cross the wire.
    let temporary = tempfile::tempdir()?;
    fs::write(
        temporary.path().join("probe.rc"),
        b"#include <winresrc.h>\r\n1 RCDATA { 7 }\r\n",
    )?;
    let mut command = Command::new(native_path(compiler));
    command
        .args(["/x", "/i"])
        .arg(native_path(&include.join("um")))
        .arg("/i")
        .arg(native_path(&include.join("shared")))
        .args(["/fo", "probe.res", "probe.rc"])
        .current_dir(temporary.path())
        .env_clear()
        .env("TEMP", temporary.path())
        .env("TMP", temporary.path())
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    for name in ["SystemRoot", "WINDIR"] {
        if let Some(value) = std::env::var_os(name) {
            command.env(name, value);
        }
    }
    let deadline = Instant::now() + Duration::from_secs(2);
    let mut child = command.spawn()?;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if Instant::now() < deadline => thread::sleep(Duration::from_millis(10)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                bail!("Windows SDK resource compiler probe did not finish");
            }
        }
    };
    let output = fs::metadata(temporary.path().join("probe.res"))?;
    ensure!(
        status.success() && output.is_file() && (1..=64 * 1024).contains(&output.len()),
        "Windows SDK resource compiler produced no usable resource"
    );
    Ok(())
}
