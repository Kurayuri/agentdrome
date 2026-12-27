//! The only production network source. Every URL component originates from
//! either a constant or a validated decimal identifier. Tests use an in-memory
//! implementation of Source, never an environment or request URL override.
use anyhow::{Context, Result, ensure};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use reqwest::{blocking::Client, redirect::Policy};
use semver::Version;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{collections::BTreeMap, io::Read, time::Duration};

pub(super) const INDEX: &str =
    "https://antigravity-hub-auto-updater-974169037036.us-central1.run.app/releases";
const STORAGE: &str = "https://storage.googleapis.com";
pub(super) const MAX_BYTES: u64 = 1024 * 1024 * 1024;

pub(super) trait Source {
    fn get(&self, url: &str, timeout: u64) -> Result<Box<dyn Read>>;
}
pub(super) struct Official;
impl Source for Official {
    fn get(&self, url: &str, timeout: u64) -> Result<Box<dyn Read>> {
        let response = Client::builder()
            .https_only(true)
            .redirect(Policy::none())
            .connect_timeout(Duration::from_secs(6))
            .timeout(Duration::from_secs(timeout))
            .build()?
            .get(url)
            .send()?;
        ensure!(response.status() == 200, "release request failed");
        Ok(Box::new(response))
    }
}

pub(super) fn arch() -> Result<&'static str> {
    match std::env::consts::ARCH {
        "x86_64" => Ok("x64"),
        "aarch64" => Ok("arm64"),
        _ => anyhow::bail!("unsupported Linux architecture"),
    }
}

fn number(value: &str) -> bool {
    !value.is_empty() && value.len() <= 20 && value.bytes().all(|b| b.is_ascii_digit())
}
fn decimal(value: &Value) -> Result<String> {
    match value {
        Value::String(v) if number(v) => Ok(v.clone()),
        Value::Number(v) if v.is_u64() => Ok(v.to_string()),
        _ => anyhow::bail!("invalid numeric release field"),
    }
}
fn stable(value: &str) -> Option<Version> {
    let version = Version::parse(value).ok()?;
    (version != Version::new(0, 0, 0) && version.pre.is_empty() && version.build.is_empty())
        .then_some(version)
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Candidate {
    pub version: String,
    pub arch: String,
    pub build: String,
    pub generation: String,
    pub size: u64,
    pub crc32c: String,
}

impl Candidate {
    pub fn validate(&self) -> Result<Version> {
        let version = stable(&self.version).context("not a stable release")?;
        ensure!(
            self.arch == arch()?
                && number(&self.build)
                && number(&self.generation)
                && (1..=MAX_BYTES).contains(&self.size),
            "invalid release metadata"
        );
        self.checksum()?;
        Ok(version)
    }
    pub fn checksum(&self) -> Result<u32> {
        let bytes: [u8; 4] = STANDARD
            .decode(&self.crc32c)?
            .try_into()
            .ok()
            .context("invalid CRC32C")?;
        Ok(u32::from_be_bytes(bytes))
    }
    pub fn directory(&self) -> String {
        // The original launcher's automatic semver selection ignores these
        // immutable directories. A crash before publication cannot activate one.
        format!(
            "agentdrome-{}-{}-{}-{}",
            self.version, self.arch, self.build, self.generation
        )
    }
    pub fn download(&self, source: &impl Source) -> Result<Box<dyn Read>> {
        self.validate()?;
        let object = object(&self.version, &self.build)?;
        source.get(
            &format!(
                "{STORAGE}/antigravity-public/{object}?generation={}",
                self.generation
            ),
            50,
        )
    }
}

fn object(version: &str, build: &str) -> Result<String> {
    ensure!(
        stable(version).is_some() && number(build),
        "invalid release identity"
    );
    Ok(format!(
        "antigravity-hub/{version}-{build}/unsigned/language_server-linux-{}",
        arch()?
    ))
}

fn fetch(source: &impl Source, url: &str, limit: u64) -> Result<Value> {
    let mut bytes = Vec::new();
    source
        .get(url, 8)?
        .take(limit + 1)
        .read_to_end(&mut bytes)?;
    ensure!(bytes.len() as u64 <= limit, "release metadata too large");
    Ok(serde_json::from_slice(&bytes)?)
}

pub(super) fn latest(source: &impl Source) -> Result<Candidate> {
    let index = fetch(source, INDEX, 1024 * 1024)?;
    let mut builds = BTreeMap::<Version, Vec<&Value>>::new();
    for row in index.as_array().context("invalid release list")? {
        if let Some(version) = row["version"].as_str().and_then(stable) {
            builds
                .entry(version)
                .or_default()
                .push(&row["execution_id"]);
        }
    }
    let (version, ids) = builds.pop_last().context("no stable release")?;
    let build = decimal(ids[0])?;
    for other in ids.iter().skip(1) {
        ensure!(decimal(other)? == build, "ambiguous stable build");
    }
    let version = version.to_string();
    let encoded = object(&version, &build)?.replace('/', "%2F");
    let url = format!(
        "{STORAGE}/storage/v1/b/antigravity-public/o/{encoded}?fields=size,crc32c,generation"
    );
    let meta = fetch(source, &url, 64 * 1024)?;
    let candidate = Candidate {
        version,
        build,
        arch: arch()?.into(),
        generation: decimal(&meta["generation"])?,
        size: decimal(&meta["size"])?.parse()?,
        crc32c: meta["crc32c"].as_str().context("missing CRC32C")?.into(),
    };
    candidate.validate()?;
    Ok(candidate)
}
