//! Minimal, dependency-light client for the AUR RPC v5 API.

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::Duration;

use anyhow::{bail, Context, Result};
use reqwest::blocking::Client;
use reqwest::StatusCode;
use serde::{Deserialize, Serialize};

use crate::config::Config;

pub const USER_AGENT: &str = concat!("nara/", env!("CARGO_PKG_VERSION"));

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct AurPackage {
    #[serde(rename = "Name")]
    pub name: String,
    #[serde(rename = "PackageBase", default)]
    pub package_base: String,
    #[serde(rename = "Version")]
    pub version: String,
    #[serde(rename = "Description", default)]
    pub description: Option<String>,
    #[serde(rename = "URL", default)]
    pub url: Option<String>,
    #[serde(rename = "NumVotes", default)]
    pub votes: u64,
    #[serde(rename = "Popularity", default)]
    pub popularity: f64,
    #[serde(rename = "OutOfDate", default)]
    pub out_of_date: Option<i64>,
    #[serde(rename = "Maintainer", default)]
    pub maintainer: Option<String>,
    #[serde(rename = "LastModified", default)]
    pub last_modified: i64,
    #[serde(rename = "URLPath", default)]
    pub url_path: String,
    #[serde(rename = "Depends", default)]
    pub depends: Vec<String>,
    #[serde(rename = "MakeDepends", default)]
    pub make_depends: Vec<String>,
    #[serde(rename = "CheckDepends", default)]
    pub check_depends: Vec<String>,
    #[serde(rename = "OptDepends", default)]
    pub opt_depends: Vec<String>,
    #[serde(rename = "Provides", default)]
    pub provides: Vec<String>,
    #[serde(rename = "Conflicts", default)]
    pub conflicts: Vec<String>,
    #[serde(rename = "Replaces", default)]
    pub replaces: Vec<String>,
    #[serde(rename = "Groups", default)]
    pub groups: Vec<String>,
    #[serde(rename = "License", default)]
    pub licenses: Vec<String>,
    #[serde(rename = "Keywords", default)]
    pub keywords: Vec<String>,
}

impl AurPackage {
    /// The repository name used by AUR clones (split packages share a base).
    pub fn base(&self) -> &str {
        if self.package_base.is_empty() {
            &self.name
        } else {
            &self.package_base
        }
    }

    pub fn is_out_of_date(&self) -> bool {
        self.out_of_date.is_some()
    }

    pub fn is_orphaned(&self) -> bool {
        self.maintainer.is_none()
    }

    /// All dependencies required to build and run this package.
    pub fn build_depends(&self) -> impl Iterator<Item = &str> {
        self.depends
            .iter()
            .chain(self.make_depends.iter())
            .chain(self.check_depends.iter())
            .map(String::as_str)
    }
}

#[derive(Debug, Deserialize)]
struct RpcResponse {
    #[serde(default)]
    resultcount: usize,
    #[serde(default)]
    results: Vec<AurPackage>,
    #[serde(default)]
    error: Option<String>,
}

pub struct AurClient {
    http: Client,
    base_url: String,
    batch_size: usize,
    retries: u32,
    cache: Mutex<HashMap<String, AurPackage>>,
}

impl AurClient {
    pub fn new(config: &Config) -> Result<Self> {
        let http = Client::builder()
            .user_agent(USER_AGENT)
            .timeout(Duration::from_secs(config.rpc.timeout_secs))
            .build()
            .context("failed to build HTTP client")?;
        Ok(Self {
            http,
            base_url: config.general.aur_url.trim_end_matches('/').to_owned(),
            batch_size: config.rpc.batch_size,
            retries: config.rpc.retries,
            cache: Mutex::new(HashMap::new()),
        })
    }

    /// Fetch metadata for many packages, using the in-memory cache first.
    pub fn info(&self, names: &[String]) -> Result<HashMap<String, AurPackage>> {
        let mut result = HashMap::new();
        let mut missing = Vec::new();

        {
            let cache = self.cache.lock().expect("aur cache poisoned");
            for name in names {
                if let Some(pkg) = cache.get(name) {
                    result.insert(name.clone(), pkg.clone());
                } else if !missing.contains(name) {
                    missing.push(name.clone());
                }
            }
        }

        for chunk in missing.chunks(self.batch_size.max(1)) {
            let fetched = self.fetch_info(chunk)?;
            let mut cache = self.cache.lock().expect("aur cache poisoned");
            for pkg in fetched {
                result.insert(pkg.name.clone(), pkg.clone());
                cache.insert(pkg.name.clone(), pkg);
            }
        }

        Ok(result)
    }

    /// Fetch metadata for a single package.
    pub fn info_one(&self, name: &str) -> Result<AurPackage> {
        let mut map = self.info(&[name.to_owned()])?;
        map.remove(name)
            .with_context(|| format!("package {name:?} was not found in the AUR"))
    }

    /// Search the AUR by name and description.
    pub fn search(&self, query: &str) -> Result<Vec<AurPackage>> {
        let url = self.search_url(query)?;
        let response: RpcResponse = self.get_json(&url)?;
        if let Some(error) = response.error {
            bail!("AUR error: {error}");
        }
        Ok(response.results)
    }

    fn fetch_info(&self, names: &[String]) -> Result<Vec<AurPackage>> {
        let mut url = reqwest::Url::parse(&format!("{}/rpc/v5/info", self.base_url))
            .context("invalid AUR base URL")?;
        {
            let mut pairs = url.query_pairs_mut();
            for name in names {
                pairs.append_pair("arg[]", name);
            }
        }
        let response: RpcResponse = self.get_json(&url)?;
        if let Some(error) = response.error {
            bail!("AUR error: {error}");
        }
        if response.resultcount > 0 && response.results.is_empty() {
            bail!("AUR returned an empty result for {} packages", names.len());
        }
        Ok(response.results)
    }

    fn search_url(&self, query: &str) -> Result<reqwest::Url> {
        let mut url = reqwest::Url::parse(&format!("{}/rpc/v5/search/", self.base_url))
            .context("invalid AUR base URL")?;
        url.path_segments_mut()
            .map_err(|()| anyhow::anyhow!("invalid AUR base URL"))?
            .push(query);
        url.query_pairs_mut().append_pair("by", "name-desc");
        Ok(url)
    }

    fn get_json<T: for<'de> Deserialize<'de>>(&self, url: &reqwest::Url) -> Result<T> {
        let mut attempt = 0;
        loop {
            attempt += 1;
            let response = self
                .http
                .get(url.clone())
                .send()
                .with_context(|| format!("failed to query {url}"));
            match response {
                Ok(response) if response.status().is_success() => {
                    return response
                        .json::<T>()
                        .with_context(|| format!("invalid JSON from {url}"));
                }
                Ok(response)
                    if response.status() == StatusCode::TOO_MANY_REQUESTS
                        || response.status().is_server_error() =>
                {
                    if attempt > self.retries {
                        bail!("AUR request failed with {}", response.status());
                    }
                    let delay = Duration::from_millis(250 * 2u64.pow(attempt - 1));
                    std::thread::sleep(delay);
                }
                Ok(response) => {
                    let status = response.status();
                    let body = response.text().unwrap_or_default();
                    bail!("AUR request failed with {status}: {}", body.trim());
                }
                Err(error) => {
                    if attempt > self.retries {
                        return Err(error).with_context(|| format!("failed to query {url}"));
                    }
                    let delay = Duration::from_millis(250 * 2u64.pow(attempt - 1));
                    std::thread::sleep(delay);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_rpc_info_payload() {
        let payload = r#"{
            "resultcount": 1,
            "results": [{
                "Name": "example",
                "PackageBase": "example",
                "Version": "1.0-1",
                "Depends": ["glibc"],
                "MakeDepends": ["cargo>=1.0"],
                "OutOfDate": null,
                "Maintainer": "someone",
                "Popularity": 3.5,
                "NumVotes": 10
            }]
        }"#;
        let response: RpcResponse = serde_json::from_str(payload).unwrap();
        assert_eq!(response.resultcount, 1);
        let pkg = &response.results[0];
        assert_eq!(pkg.base(), "example");
        assert_eq!(pkg.depends, vec!["glibc"]);
        assert!(!pkg.is_out_of_date());
        assert!(!pkg.is_orphaned());
    }

    #[test]
    fn split_package_uses_package_base() {
        let pkg: AurPackage = serde_json::from_str(
            r#"{"Name":"foo-git","PackageBase":"foo","Version":"1-1","Maintainer":null}"#,
        )
        .unwrap();
        assert_eq!(pkg.base(), "foo");
        assert!(pkg.is_orphaned());
    }
}
