//! Explicit network audit of every registry package in Cargo.lock, all targets.
use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::BTreeSet,
    path::PathBuf,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

#[derive(Deserialize)]
struct Lock {
    package: Vec<Package>,
}
#[derive(Clone, Deserialize)]
struct Package {
    name: String,
    version: String,
    source: Option<String>,
}

/// Advisories looked at and accepted: `xtask/accepted-advisories.toml`.
#[derive(Deserialize)]
struct AcceptedList {
    #[serde(default)]
    advisory: Vec<Accepted>,
}
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Accepted {
    id: String,
    package: String,
    version: String,
    /// A condition that has to hold for the reason to hold.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    requires: Option<String>,
    reviewed: String,
    reason: String,
}

/// Whether rust-toolchain.toml pins a stable release.
fn stable_toolchain(text: &str) -> bool {
    let channel = toml::from_str::<Value>(text).ok().and_then(|v| {
        v.get("toolchain")?
            .get("channel")?
            .as_str()
            .map(str::to_owned)
    });
    channel.is_some_and(|c| {
        c == "stable"
            || (!c.is_empty()
                && c.split('.')
                    .all(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit())))
    })
}

/// What the audit found, split into what still needs resolving and what was
/// accepted, plus accepted entries nothing matched any more.
struct Judged {
    open: Vec<Value>,
    accepted: Vec<Value>,
    stale: Vec<String>,
}
fn judge(findings: Vec<Value>, list: &[Accepted], stable: bool) -> Result<Judged> {
    for entry in list {
        if let Some(condition) = entry.requires.as_deref()
            && condition != "stable-toolchain"
        {
            bail!("{}: unknown condition {condition:?}", entry.id);
        }
    }
    let applies = |e: &Accepted| e.requires.is_none() || stable;
    let mut used = vec![false; list.len()];
    let (mut open, mut accepted) = (vec![], vec![]);
    for finding in findings {
        let matched = list.iter().position(|e| {
            finding["id"] == e.id
                && finding["package"] == e.package
                && finding["version"] == e.version
        });
        if let Some(i) = matched {
            used[i] = true;
        }
        match matched.filter(|&i| applies(&list[i])) {
            Some(i) => {
                let mut f = finding;
                f["accepted"] = serde_json::to_value(&list[i])?;
                accepted.push(f);
            }
            None => open.push(finding),
        }
    }
    let stale = list
        .iter()
        .zip(used)
        .filter(|(_, used)| !used)
        .map(|(e, _)| format!("{} in {} {}", e.id, e.package, e.version))
        .collect();
    Ok(Judged {
        open,
        accepted,
        stale,
    })
}

#[tokio::main]
async fn main() -> Result<()> {
    let mut args = std::env::args().skip(1);
    if args.next().as_deref() != Some("audit") {
        bail!("usage: cargo run --locked -p xtask -- audit [report.json]");
    }
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .context("workspace root")?
        .to_owned();
    let output = args
        .next()
        .map(PathBuf::from)
        .unwrap_or_else(|| root.join("docs/evidence/dependency-audit.json"));
    if args.next().is_some() {
        bail!("unexpected audit argument");
    }
    let bytes = std::fs::read(root.join("Cargo.lock"))?;
    let lock: Lock = toml::from_str(std::str::from_utf8(&bytes)?)?;
    let packages: Vec<_> = lock
        .package
        .into_iter()
        .filter(|p| {
            p.source
                .as_deref()
                .is_some_and(|s| s.starts_with("registry+"))
        })
        .collect();
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(45))
        .redirect(reqwest::redirect::Policy::none())
        .build()?;
    let mut findings = vec![];
    for batch in packages.chunks(100) {
        let mut pending: Vec<_> = batch.iter().cloned().map(|p| (p, String::new())).collect();
        let mut seen_tokens = BTreeSet::new();
        for _ in 0..20 {
            let queries: Vec<_> = pending.iter().map(|(p,token)| {
                let mut q = json!({"package":{"name":p.name,"ecosystem":"crates.io"},"version":p.version});
                if !token.is_empty() { q["page_token"] = json!(token); }
                q
            }).collect();
            let response: Value = client
                .post("https://api.osv.dev/v1/querybatch")
                .json(&json!({"queries":queries}))
                .send()
                .await
                .context("OSV audit unavailable; no clean result is claimed")?
                .error_for_status()?
                .json()
                .await?;
            let results = response
                .get("results")
                .and_then(Value::as_array)
                .context("OSV returned no result array")?;
            if results.len() != pending.len() {
                bail!("OSV returned an incomplete batch");
            }
            let mut next = vec![];
            for ((p, _), result) in pending.into_iter().zip(results) {
                if !result.is_object() || result.get("error").is_some() {
                    bail!("OSV package query failed: {} {}", p.name, p.version);
                }
                if let Some(vulns) = result.get("vulns") {
                    for vuln in vulns.as_array().context("malformed OSV vulnerabilities")? {
                        let id = vuln
                            .get("id")
                            .and_then(Value::as_str)
                            .context("missing advisory id")?;
                        findings.push(json!({"package":p.name,"version":p.version,"id":id,"url":format!("https://osv.dev/vulnerability/{id}")}));
                    }
                }
                if let Some(token) = result.get("next_page_token") {
                    let token = token.as_str().context("invalid OSV page token")?;
                    if !token.is_empty() {
                        if !seen_tokens.insert((
                            p.name.clone(),
                            p.version.clone(),
                            token.to_owned(),
                        )) {
                            bail!("OSV repeated a page token");
                        }
                        next.push((p, token.to_owned()));
                    }
                }
            }
            pending = next;
            if pending.is_empty() {
                break;
            }
        }
        if !pending.is_empty() {
            bail!("OSV exceeded the bounded pagination limit; audit incomplete");
        }
    }
    let list: AcceptedList = toml::from_str(
        &std::fs::read_to_string(root.join("xtask/accepted-advisories.toml"))
            .context("xtask/accepted-advisories.toml")?,
    )
    .context("xtask/accepted-advisories.toml")?;
    let stable = std::fs::read_to_string(root.join("rust-toolchain.toml"))
        .is_ok_and(|t| stable_toolchain(&t));
    let found = findings.len();
    let Judged {
        open: findings,
        accepted,
        stale,
    } = judge(findings, &list.advisory, stable)?;
    let clean = findings.is_empty() && stale.is_empty();
    // `findings` are what still needs resolving; `accepted` were looked at,
    // each with its reason.
    let report = json!({"schema_version":1,"provider":"https://api.osv.dev/v1/querybatch","queried_at_unix_seconds":SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs(),"cargo_lock_sha256":hmesh_security::sha256_hex(&bytes),"registry_packages_checked":packages.len(),"all_lockfile_targets":true,"complete":true,"status":if clean {"passed"} else {"failed"},"findings":findings,"accepted":accepted,"stale_accepted":stale});
    if let Some(parent) = output.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(&output, serde_json::to_vec_pretty(&report)?)?;
    println!(
        "Dependency audit: {} registry packages, {found} findings, {} accepted; {}",
        packages.len(),
        accepted.len(),
        output.display()
    );
    for f in &accepted {
        println!(
            "  accepted {} in {} {} (reviewed {})",
            f["id"].as_str().unwrap_or(""),
            f["package"].as_str().unwrap_or(""),
            f["version"].as_str().unwrap_or(""),
            f["accepted"]["reviewed"].as_str().unwrap_or("")
        );
    }
    if !findings.is_empty() {
        bail!("known vulnerability advisories require resolution");
    }
    if !stale.is_empty() {
        bail!(
            "no longer found, remove from xtask/accepted-advisories.toml: {}",
            stale.join(", ")
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn finding(id: &str, package: &str, version: &str) -> Value {
        json!({"id":id,"package":package,"version":version,"url":"u"})
    }
    fn entry(id: &str, package: &str, version: &str, requires: Option<&str>) -> Accepted {
        Accepted {
            id: id.into(),
            package: package.into(),
            version: version.into(),
            requires: requires.map(str::to_owned),
            reviewed: "2026-12-02".into(),
            reason: "why".into(),
        }
    }

    #[test]
    fn only_the_exact_advisory_package_and_version_is_accepted() {
        let list = [entry(
            "RUSTSEC-1",
            "dalek",
            "4.1.3",
            Some("stable-toolchain"),
        )];
        let judged = judge(
            vec![
                finding("RUSTSEC-1", "dalek", "4.1.3"),
                finding("RUSTSEC-1", "dalek", "4.1.4"),
                finding("RUSTSEC-2", "dalek", "4.1.3"),
                finding("RUSTSEC-1", "other", "4.1.3"),
            ],
            &list,
            true,
        )
        .unwrap();
        assert_eq!(judged.accepted.len(), 1);
        assert_eq!(judged.accepted[0]["accepted"]["reason"], "why");
        assert_eq!(judged.open.len(), 3);
        assert!(judged.stale.is_empty());
    }

    #[test]
    fn a_reason_that_needs_a_stable_toolchain_does_not_hold_on_nightly() {
        let list = [entry(
            "RUSTSEC-1",
            "dalek",
            "4.1.3",
            Some("stable-toolchain"),
        )];
        let judged = judge(vec![finding("RUSTSEC-1", "dalek", "4.1.3")], &list, false).unwrap();
        assert_eq!(judged.open.len(), 1);
        assert!(judged.accepted.is_empty());
        assert!(judged.stale.is_empty(), "still found, so not stale");
    }

    #[test]
    fn an_entry_nothing_matches_any_more_is_reported() {
        let list = [entry("RUSTSEC-1", "dalek", "4.1.3", None)];
        let judged = judge(vec![], &list, true).unwrap();
        assert_eq!(judged.stale, ["RUSTSEC-1 in dalek 4.1.3"]);
    }

    #[test]
    fn an_unknown_condition_is_refused() {
        let list = [entry("RUSTSEC-1", "dalek", "4.1.3", Some("no-avx"))];
        assert!(judge(vec![], &list, true).is_err());
    }

    #[test]
    fn only_a_stable_release_counts_as_stable() {
        let channel = |c: &str| stable_toolchain(&format!("[toolchain]\nchannel = \"{c}\"\n"));
        assert!(channel("1.90.0"));
        assert!(channel("stable"));
        assert!(!channel("nightly"));
        assert!(!channel("nightly-2026-11-01"));
        assert!(!channel("beta"));
        assert!(!channel("1.90.0-beta.1"));
        assert!(!stable_toolchain("not toml"));
    }

    #[test]
    fn the_accepted_list_in_the_repository_reads() {
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        let list: AcceptedList = toml::from_str(
            &std::fs::read_to_string(root.join("accepted-advisories.toml")).unwrap(),
        )
        .unwrap();
        assert!(list.advisory.iter().all(|e| !e.reason.trim().is_empty()));
        let toolchain =
            std::fs::read_to_string(root.parent().unwrap().join("rust-toolchain.toml")).unwrap();
        assert!(stable_toolchain(&toolchain));
    }
}
