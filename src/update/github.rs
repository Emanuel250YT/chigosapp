//! Where releases come from: the public repository's GitHub Releases. Requests carry a generic
//! User-Agent and nothing about the person, the account or the computer.
//!
//! GitHub's API answers 60 requests an hour per address without an account, which a shared
//! network can use up; then the release page's redirect names the latest tag instead, and the
//! files are fetched by the names the release workflow gives them (the signature still decides).

use std::io::Read;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, bail};
use serde::Deserialize;
use ureq::ResponseExt;

use crate::update::{Asset, Release, Source, parse_version};

const API: &str = "https://api.github.com/repos/Emanuel250YT/chigosapp/releases/latest";
/// Redirects to the latest release's page, `…/releases/tag/v1.2.3`; not rate limited.
const PAGE: &str = "https://github.com/Emanuel250YT/chigosapp/releases/latest";
const DOWNLOADS: &str = "https://github.com/Emanuel250YT/chigosapp/releases/download";
const USER_AGENT: &str = "Chigosapp-Updater";
/// The API's answer is a few kilobytes; anything near this is not it.
const MOST_JSON: u64 = 1 << 20;

pub struct GitHub {
    agent: ureq::Agent,
    api: String,
    page: String,
    downloads: String,
}

impl GitHub {
    pub fn official() -> Self {
        Self::at(API, PAGE, DOWNLOADS)
    }

    /// The same requests against other addresses: tests serve them from a local fake.
    pub fn at(api: &str, page: &str, downloads: &str) -> Self {
        #[allow(deprecated)]
        let provider = rustls::crypto::ring::default_provider();
        let tls = ureq::tls::TlsConfig::builder()
            .unversioned_rustls_crypto_provider(Arc::new(provider))
            .build();
        let agent = ureq::Agent::config_builder()
            .user_agent(USER_AGENT)
            // Statuses are answers here: 404 means no release yet, 403 a rate limit.
            .http_status_as_error(false)
            .timeout_connect(Some(Duration::from_secs(15)))
            .timeout_global(Some(Duration::from_secs(600)))
            .tls_config(tls)
            .build()
            .new_agent();
        Self {
            agent,
            api: api.to_owned(),
            page: page.to_owned(),
            downloads: downloads.to_owned(),
        }
    }

    /// The latest release from its page's redirect, for when the API is rate limited.
    fn latest_from_page(&self) -> anyhow::Result<Option<Release>> {
        let response = self
            .agent
            .head(&self.page)
            .call()
            .context("opening the latest release's page")?;
        if !response.status().is_success() {
            bail!("the latest release's page answered {}", response.status());
        }
        let path = response.get_uri().path().to_owned();
        let tag = path.rsplit('/').next().unwrap_or_default();
        // With no release, the page goes to the list of releases instead of a tag.
        if !path.contains("/tag/") || parse_version(tag).is_none() {
            return Ok(None);
        }
        let version = tag.trim_start_matches('v').to_owned();
        let assets = Release::asset_names(&version)
            .into_iter()
            .map(|name| Asset {
                url: format!("{}/{tag}/{name}", self.downloads),
                name,
            })
            .collect();
        Ok(Some(Release { version, assets }))
    }
}

#[derive(Deserialize)]
struct ApiRelease {
    tag_name: String,
    #[serde(default)]
    assets: Vec<ApiAsset>,
}

#[derive(Deserialize)]
struct ApiAsset {
    name: String,
    browser_download_url: String,
}

impl Source for GitHub {
    fn latest(&self) -> anyhow::Result<Option<Release>> {
        let mut response = self
            .agent
            .get(&self.api)
            .header("Accept", "application/vnd.github+json")
            .call()
            .context("asking GitHub for the latest release")?;
        match response.status().as_u16() {
            200 => {}
            404 => return Ok(None),
            403 | 429 => {
                crate::paths::debug_log(
                    "update: GitHub's API is rate limited here; reading the release page instead",
                );
                return self.latest_from_page();
            }
            code => bail!("GitHub answered {code} for the latest release"),
        }
        let text = response
            .body_mut()
            .with_config()
            .limit(MOST_JSON)
            .read_to_string()
            .context("reading the latest release")?;
        let release: ApiRelease =
            serde_json::from_str(&text).context("reading the latest release")?;
        if parse_version(&release.tag_name).is_none() {
            bail!("the latest release's tag is {:?}", release.tag_name);
        }
        Ok(Some(Release {
            version: release.tag_name.trim_start_matches('v').to_owned(),
            assets: release
                .assets
                .into_iter()
                .map(|asset| Asset {
                    name: asset.name,
                    url: asset.browser_download_url,
                })
                .collect(),
        }))
    }

    fn fetch(
        &self,
        url: &str,
        most: u64,
        progress: &mut dyn FnMut(u64, Option<u64>),
    ) -> anyhow::Result<Vec<u8>> {
        let name = url.rsplit('/').next().unwrap_or(url).to_owned();
        let response = self
            .agent
            .get(url)
            .call()
            .with_context(|| format!("downloading {name}"))?;
        if !response.status().is_success() {
            bail!("downloading {name}: {}", response.status());
        }
        let total = response.body().content_length().filter(|&n| n > 0);
        if total.is_some_and(|total| total > most) {
            bail!("{name} is {} bytes", total.unwrap_or_default());
        }
        let mut reader = response.into_body().into_with_config().limit(most).reader();
        let mut bytes = Vec::with_capacity(total.unwrap_or_default() as usize);
        let mut chunk = vec![0; 64 << 10];
        loop {
            let read = reader
                .read(&mut chunk)
                .with_context(|| format!("downloading {name}"))?;
            if read == 0 {
                break;
            }
            bytes.extend_from_slice(&chunk[..read]);
            progress(bytes.len() as u64, total);
        }
        if total.is_some_and(|total| total != bytes.len() as u64) {
            bail!("{name} arrived cut short");
        }
        Ok(bytes)
    }
}
