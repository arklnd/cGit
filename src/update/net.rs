//! The HTTP side of updating: the only code in cGit that opens a connection by itself.

use std::fmt;

use super::{Endpoints, Entry};

#[derive(Debug)]
#[cfg_attr(not(feature = "self-update"), allow(dead_code))]
pub enum NetError {
    /// HTTP 404: no such release or file.
    NotFound,
    Other(String),
}

impl fmt::Display for NetError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            NetError::NotFound => f.write_str("not found (HTTP 404)"),
            NetError::Other(s) => f.write_str(s),
        }
    }
}

#[cfg(feature = "self-update")]
mod imp {
    use std::sync::Arc;
    use std::time::Duration;

    use ureq::Agent;
    use ureq::tls::{TlsConfig, TlsProvider};

    use super::{Endpoints, Entry, NetError};

    /// Room for the list of releases (about 10 KB per release).
    const MAX_LIST: u64 = 16 * 1024 * 1024;
    const MAX_TEXT: u64 = 1024 * 1024;

    fn agent(timeout: Duration) -> Agent {
        // rustls marks its ring provider deprecated because ring has no post-quantum key
        // exchange; GitHub's classic one is all this needs, and aws-lc (the alternative) wants
        // NASM to build on Windows
        #[allow(deprecated)]
        let provider = rustls::crypto::ring::default_provider();
        // proxies come from the usual HTTPS_PROXY / ALL_PROXY / NO_PROXY variables
        let tls = TlsConfig::builder()
            .provider(TlsProvider::Rustls)
            .unversioned_rustls_crypto_provider(Arc::new(provider))
            .build();
        Agent::config_builder()
            .tls_config(tls)
            .timeout_global(Some(timeout))
            .user_agent(format!(
                "cGit/{} (+https://github.com/{})",
                crate::update::current_version_str(),
                crate::update::REPO
            ))
            .build()
            .into()
    }

    fn fail(e: ureq::Error) -> NetError {
        match e {
            ureq::Error::StatusCode(404) => NetError::NotFound,
            ureq::Error::StatusCode(403 | 429) => NetError::Other(
                "GitHub is limiting requests from this address, try again later".to_string(),
            ),
            ureq::Error::StatusCode(code) => {
                NetError::Other(format!("server answered HTTP {code}"))
            }
            other => NetError::Other(other.to_string()),
        }
    }

    pub fn fetch_releases(ep: &Endpoints) -> Result<Vec<Entry>, NetError> {
        let mut response = agent(Duration::from_secs(15))
            .get(&ep.releases)
            .header("Accept", "application/vnd.github+json")
            .header("X-GitHub-Api-Version", "2022-11-28")
            .call()
            .map_err(fail)?;
        let body = response
            .body_mut()
            .with_config()
            .limit(MAX_LIST)
            .read_to_string()
            .map_err(fail)?;
        crate::update::parse_releases(&body).map_err(NetError::Other)
    }

    pub fn get_bytes(url: &str, limit: u64) -> Result<Vec<u8>, NetError> {
        let mut response = agent(Duration::from_secs(300))
            .get(url)
            .call()
            .map_err(fail)?;
        response
            .body_mut()
            .with_config()
            .limit(limit)
            .read_to_vec()
            .map_err(fail)
    }

    pub fn get_text(url: &str) -> Result<String, NetError> {
        let bytes = get_bytes(url, MAX_TEXT)?;
        String::from_utf8(bytes).map_err(|_| NetError::Other("the answer is not text".to_string()))
    }
}

#[cfg(not(feature = "self-update"))]
mod imp {
    use super::{Endpoints, Entry, NetError};

    pub fn fetch_releases(_: &Endpoints) -> Result<Vec<Entry>, NetError> {
        Err(NetError::Other(
            "this build of cGit was made without update support".to_string(),
        ))
    }
}

pub use imp::*;
