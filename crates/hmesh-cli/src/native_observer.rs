use anyhow::{Context, Result};
use hmesh_core::{native_delegation::NativeProfile, progress::native_usage::Observation};
use serde_json::{Value, json};
use std::{
    fs::OpenOptions,
    io::{Read, Write},
    path::Path,
};
use uuid::Uuid;

pub async fn observe(dir: &Path, profile: Uuid) -> Result<Value> {
    let mut bytes = Vec::new();
    std::io::stdin().take(16_385).read_to_end(&mut bytes)?;
    anyhow::ensure!(bytes.len() <= 16_384, "native observation exceeds 16 KiB");
    let body: Observation = serde_json::from_slice(&bytes).context("invalid native observation")?;
    hmesh_mcp::observe_native(dir, profile, &body).await
}

pub fn export(dir: &Path, profile: &NativeProfile, output: &Path, content: bool) -> Result<Value> {
    let code = match profile.harness.as_str() {
        "pi" => include_str!("native_observers/pi.js"),
        "dsh" => include_str!("native_observers/dsh.js"),
        _ => anyhow::bail!("native observation export supports Pi and DSH"),
    };
    let settings = json!({
        "binary": std::env::current_exe()?,
        "node": dir.canonicalize()?,
        "profile": profile.profile_id,
        "content":content,
    });
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(output)?;
    writeln!(file, "const config = {settings};")?;
    file.write_all(include_str!("native_observers/common.js").as_bytes())?;
    file.write_all(code.as_bytes())?;
    Ok(
        json!({"output":output,"harness":profile.harness,"profile_id":profile.profile_id,"includes_content":content}),
    )
}
