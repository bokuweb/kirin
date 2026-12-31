use super::*;
use reqwest::{Client, StatusCode, header};
use std::net::{IpAddr, SocketAddr};

/// Preserve typed retry information internally, while legacy callers keep the
/// same sanitized domain errors. Guard/validation failures are never transient.
pub(super) enum FetchFailure {
    Status {
        status: StatusCode,
        retry_after: Option<Duration>,
    },
    Transport(Error),
    Rejected(Error),
}
impl From<Error> for FetchFailure {
    fn from(error: Error) -> Self {
        Self::Rejected(error)
    }
}
impl FetchFailure {
    fn into_error(self) -> Error {
        match self {
            Self::Status { .. } => Error::Adapter("well-known HTTP status".into()),
            Self::Transport(error) | Self::Rejected(error) => error,
        }
    }
}
fn retry_after(headers: &header::HeaderMap) -> Option<Duration> {
    let raw = headers.get(header::RETRY_AFTER)?.to_str().ok()?.trim();
    if let Ok(seconds) = raw.parse::<f64>() {
        return seconds
            .is_finite()
            .then(|| Duration::try_from_secs_f64(seconds.max(0.0)).unwrap_or(Duration::MAX));
    }
    let at = httpdate::parse_http_date(raw).ok()?;
    Some(
        at.duration_since(std::time::SystemTime::now())
            .unwrap_or_default(),
    )
}

pub(super) struct Transfer<'a> {
    source: &'a WellKnownSource,
    clients: BTreeMap<String, Client>,
}
impl<'a> Transfer<'a> {
    pub(super) fn new(source: &'a WellKnownSource) -> Self {
        Self {
            source,
            clients: BTreeMap::new(),
        }
    }
    pub(super) async fn get(&mut self, url: Url, limit: usize) -> Result<Vec<u8>> {
        self.download(url, limit, false, false)
            .await
            .map_err(FetchFailure::into_error)?
            .ok_or(Error::Integrity)
    }
    pub(super) async fn get_optional(&mut self, url: Url, limit: usize) -> Result<Option<Vec<u8>>> {
        self.get_observed(url, limit)
            .await
            .map_err(FetchFailure::into_error)
    }
    pub(super) async fn get_identity(&mut self, url: Url, limit: usize) -> Result<Vec<u8>> {
        self.download(url, limit, false, true)
            .await
            .map_err(FetchFailure::into_error)?
            .ok_or(Error::Integrity)
    }
    pub(super) async fn get_observed(
        &mut self,
        url: Url,
        limit: usize,
    ) -> std::result::Result<Option<Vec<u8>>, FetchFailure> {
        self.download(url, limit, true, false).await
    }
    async fn download(
        &mut self,
        mut url: Url,
        limit: usize,
        optional: bool,
        identity: bool,
    ) -> std::result::Result<Option<Vec<u8>>, FetchFailure> {
        for hop in 0..=5 {
            url = super::address::checked_url(url.as_str())?;
            let key = url.origin().ascii_serialization();
            if !self.clients.contains_key(&key) {
                let host = url
                    .host_str()
                    .ok_or_else(invalid_url)?
                    .trim_matches(['[', ']']);
                let port = url.port_or_known_default().ok_or_else(invalid_url)?;
                #[cfg(test)]
                let overrides = self
                    .source
                    .test_addresses
                    .as_ref()
                    .and_then(|map| map.get(host))
                    .cloned();
                #[cfg(not(test))]
                let overrides: Option<Vec<SocketAddr>> = None;
                let addresses = if let Some(addresses) = overrides {
                    addresses
                } else {
                    let addresses = tokio::net::lookup_host((host, port))
                        .await
                        .map_err(|_| {
                            FetchFailure::Transport(Error::Adapter("well-known DNS lookup".into()))
                        })?
                        .take(33)
                        .collect();
                    checked_addresses(addresses)?
                };
                let client = Client::builder()
                    .no_proxy()
                    .redirect(reqwest::redirect::Policy::none())
                    .retry(reqwest::retry::never())
                    .connect_timeout(self.source.deadline.min(Duration::from_secs(10)))
                    .user_agent("kirin-skill-http/0.1")
                    .resolve_to_addrs(host, &addresses)
                    .build()
                    .map_err(|_| Error::Adapter("well-known HTTP client".into()))?;
                self.clients.insert(key.clone(), client);
            }
            let client = self.clients.get(&key).ok_or(Error::Integrity)?;
            let request = client.get(url.clone()).header(header::ACCEPT, "*/*");
            let request = if identity {
                request.header(header::ACCEPT_ENCODING, "identity")
            } else {
                request
            };
            let mut response = request.send().await.map_err(|_| {
                FetchFailure::Transport(Error::Adapter("well-known HTTP request".into()))
            })?;
            if matches!(response.status().as_u16(), 301 | 302 | 303 | 307 | 308) {
                if hop == 5 {
                    return Err(Error::Adapter("well-known redirect limit".into()).into());
                }
                let location = response
                    .headers()
                    .get(header::LOCATION)
                    .and_then(|value| value.to_str().ok())
                    .ok_or_else(invalid_url)?;
                let next = url.join(location).map_err(|_| invalid_url())?;
                // Credentials cannot be introduced on a subsequent hop. HTTPS
                // downloads cannot be redirected onto plaintext transport.
                if url.scheme() == "https" && next.scheme() != "https" {
                    return Err(invalid_url().into());
                }
                url = super::address::checked_url(next.as_str())?;
                continue;
            }
            if optional && matches!(response.status().as_u16(), 404 | 410) {
                return Ok(None);
            }
            if response.status() != StatusCode::OK {
                #[cfg(test)]
                if response.status() == StatusCode::TOO_MANY_REQUESTS {
                    self.source.test_throttled.notify_one();
                }
                return Err(FetchFailure::Status {
                    status: response.status(),
                    retry_after: retry_after(response.headers()),
                });
            }
            if response
                .content_length()
                .is_some_and(|size| size > limit as u64)
            {
                return Err(Error::Invalid("well-known response size".into()).into());
            }
            let mut bytes = Vec::new();
            while let Some(chunk) = response.chunk().await.map_err(|_| {
                FetchFailure::Transport(Error::Adapter("well-known response body".into()))
            })? {
                if chunk.len() > limit.saturating_sub(bytes.len()) {
                    return Err(Error::Invalid("well-known response size".into()).into());
                }
                bytes.extend_from_slice(&chunk);
            }
            return Ok(Some(bytes));
        }
        Err(Error::Integrity.into())
    }
}

pub(super) fn checked_addresses(addresses: Vec<SocketAddr>) -> Result<Vec<SocketAddr>> {
    if addresses.is_empty()
        || addresses.len() > 32
        || addresses.iter().any(|address| !public_ip(address.ip()))
    {
        return Err(invalid_url());
    }
    Ok(addresses)
}

/// Conservative public unicast policy. Reject transition mechanisms, local,
/// documentation, benchmarking, multicast and reserved address ranges.
pub(super) fn public_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(ip) => {
            let [a, b, c, _] = ip.octets();
            !matches!(a, 0 | 10 | 127 | 224..=255)
                && !(a == 100 && (64..=127).contains(&b))
                && !(a == 169 && b == 254)
                && !(a == 172 && (16..=31).contains(&b))
                && !(a == 192 && (b == 168 || b == 0 || (b == 88 && c == 99)))
                && !(a == 198 && ((18..=19).contains(&b) || (b == 51 && c == 100)))
                && !(a == 203 && b == 0 && c == 113)
        }
        IpAddr::V6(ip) => {
            let s = ip.segments();
            (0x2000..=0x3fff).contains(&s[0])
                && !(s[0] == 0x2001 && (s[1] <= 0x1ff || s[1] == 0xdb8))
                && s[0] != 0x2002
                && !(s[0] == 0x3fff && s[1] <= 0x0fff)
        }
    }
}
