//! Remote image admission and download. Every URL, including each redirect target, must pass
//! [`admit`] before a request is built; the transport never follows a redirect on its own.
use reqwest::header;
use std::time::Duration;
use url::Url;

/// Image hosts the movie metadata proxy and the TV catalog (SkyHook) publish, plus fanart.tv,
/// which both reference. Anything else is refused at record time and again before a fetch.
pub const ALLOWED_HOSTS: [&str; 5] = [
    "image.tmdb.org",
    "artworks.thetvdb.com",
    "thetvdb.com",
    "www.thetvdb.com",
    "assets.fanart.tv",
];
/// Same bound as local title-folder artwork.
pub(crate) const MAX_IMAGE_BYTES: usize = 8 * 1024 * 1024;
const MAX_URL_BYTES: usize = 2048;
const MAX_REDIRECTS: usize = 3;
const MAX_ETAG_BYTES: usize = 256;
const MAX_LAST_MODIFIED_BYTES: usize = 64;
const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
/// Longest silence between two body reads.
const READ_TIMEOUT: Duration = Duration::from_secs(10);
/// Whole download, redirects included.
pub(super) const FETCH_TIMEOUT: Duration = Duration::from_secs(30);

pub(crate) const JPEG: &str = "image/jpeg";
pub(crate) const PNG: &str = "image/png";
pub(crate) const GIF: &str = "image/gif";
pub(crate) const WEBP: &str = "image/webp";

/// Full policy check for a provider image URL: HTTPS on the default port, an allowlisted host,
/// no credentials or fragment, bounded length and no whitespace or control characters.
pub fn admit(raw: &str) -> Option<Url> {
    if raw.is_empty()
        || raw.len() > MAX_URL_BYTES
        || raw.chars().any(|c| c.is_control() || c.is_whitespace())
    {
        return None;
    }
    let url = Url::parse(raw).ok()?;
    let host_allowed = matches!(url.host(), Some(url::Host::Domain(host))
        if ALLOWED_HOSTS.contains(&host));
    if url.scheme() != "https"
        || !host_allowed
        || url.port().is_some()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.fragment().is_some()
        || url.path() == "/"
        || url.as_str().len() > MAX_URL_BYTES
    {
        return None;
    }
    Some(url)
}

/// Whether the URL's path names an SVG file, which the fetcher would always refuse.
pub(crate) fn is_svg(url: &Url) -> bool {
    url.path()
        .rsplit_once('.')
        .is_some_and(|(_, ext)| ext.eq_ignore_ascii_case("svg"))
}

/// Checks the format envelope (signature and trailer) without decoding the image, which also
/// rejects a truncated body. Returns the detected media type.
pub(crate) fn sniff(bytes: &[u8]) -> Option<&'static str> {
    if bytes.starts_with(&[0xff, 0xd8, 0xff])
        && bytes.windows(2).any(|pair| pair == [0xff, 0xda])
        && bytes.ends_with(&[0xff, 0xd9])
    {
        return Some(JPEG);
    }
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR")
        && bytes.len() >= 45
        && bytes[16..20] != [0; 4]
        && bytes[20..24] != [0; 4]
        && bytes.ends_with(b"\0\0\0\0IEND\xaeB\x60\x82")
    {
        return Some(PNG);
    }
    if (bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a"))
        && bytes.len() >= 24
        && bytes[6..8] != [0; 2]
        && bytes[8..10] != [0; 2]
        && bytes.ends_with(&[0x3b])
    {
        return Some(GIF);
    }
    if bytes.len() >= 20
        && bytes.starts_with(b"RIFF")
        && &bytes[8..12] == b"WEBP"
        && matches!(&bytes[12..16], b"VP8 " | b"VP8L" | b"VP8X")
        && u32::from_le_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]) as usize + 8 == bytes.len()
    {
        return Some(WEBP);
    }
    None
}

/// The stored media type as one of the four served constants.
pub(crate) fn known_mime(value: &str) -> Option<&'static str> {
    [JPEG, PNG, GIF, WEBP].into_iter().find(|m| *m == value)
}

fn declared(headers: &header::HeaderMap) -> Option<&'static str> {
    let value = headers.get(header::CONTENT_TYPE)?.to_str().ok()?;
    let essence = value.split(';').next()?.trim().to_ascii_lowercase();
    known_mime(&essence)
}

fn validator(headers: &header::HeaderMap, name: header::HeaderName, max: usize) -> Option<String> {
    let value = headers.get(name)?.to_str().ok()?;
    (!value.is_empty() && value.len() <= max && value.bytes().all(|b| (0x20..0x7f).contains(&b)))
        .then(|| value.to_owned())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FetchError {
    /// The URL or a redirect target is outside the policy, or the redirect chain is too long.
    Refused,
    Status(u16),
    TooLarge,
    /// Wrong or mismatched media type, failed envelope check, or a malformed response.
    Invalid,
    Transport,
    Timeout,
}
impl FetchError {
    pub(crate) fn code(self) -> &'static str {
        match self {
            Self::Refused => "refused",
            Self::Status(_) => "status",
            Self::TooLarge => "too_large",
            Self::Invalid => "invalid",
            Self::Transport => "transport",
            Self::Timeout => "timeout",
        }
    }
}

#[derive(Clone, Debug, Default)]
pub(crate) struct Validators {
    pub(crate) etag: Option<String>,
    pub(crate) last_modified: Option<String>,
}
pub(crate) struct Body {
    pub(crate) bytes: Vec<u8>,
    pub(crate) mime: &'static str,
    pub(crate) validators: Validators,
}
pub(crate) enum Fetched {
    NotModified,
    Body(Body),
}

/// Where admitted URLs are sent. Only [`Transport::Direct`] is reachable from production code;
/// the fixture variant keeps the full admission policy and only changes the socket it dials.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Transport {
    Direct,
    /// `https://host/path?q` is requested as `http://127.0.0.1:{port}/host/path?q`.
    LoopbackFixture(u16),
}
impl Transport {
    fn target(self, url: &Url) -> Option<Url> {
        match self {
            Self::Direct => Some(url.clone()),
            Self::LoopbackFixture(port) => {
                let mut target =
                    format!("http://127.0.0.1:{port}/{}{}", url.host_str()?, url.path());
                if let Some(query) = url.query() {
                    target.push('?');
                    target.push_str(query);
                }
                Url::parse(&target).ok()
            }
        }
    }
}

pub(crate) struct Fetcher {
    client: reqwest::Client,
    transport: Transport,
}
impl Fetcher {
    pub(crate) fn new(transport: Transport) -> Result<Self, reqwest::Error> {
        let client = reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .retry(reqwest::retry::never())
            .referer(false)
            .connection_verbose(false)
            .connect_timeout(CONNECT_TIMEOUT)
            .read_timeout(READ_TIMEOUT)
            .timeout(FETCH_TIMEOUT)
            .pool_max_idle_per_host(2)
            .pool_idle_timeout(Duration::from_secs(30))
            .user_agent("hrrdarr/0.1")
            .build()?;
        Ok(Self { client, transport })
    }

    /// `url` must already be admitted. Conditional headers are sent only with `validators`.
    pub(crate) async fn fetch(
        &self,
        url: &Url,
        validators: Option<&Validators>,
    ) -> Result<Fetched, FetchError> {
        tokio::time::timeout(FETCH_TIMEOUT, self.follow(url, validators))
            .await
            .map_err(|_| FetchError::Timeout)?
    }

    async fn follow(
        &self,
        url: &Url,
        validators: Option<&Validators>,
    ) -> Result<Fetched, FetchError> {
        let mut current = admit(url.as_str()).ok_or(FetchError::Refused)?;
        for _ in 0..=MAX_REDIRECTS {
            let target = self.transport.target(&current).ok_or(FetchError::Refused)?;
            let mut request = self
                .client
                .get(target)
                .header(
                    header::ACCEPT,
                    "image/jpeg, image/png, image/gif, image/webp",
                )
                .header(header::ACCEPT_ENCODING, "identity");
            if let Some(v) = validators {
                if let Some(etag) = &v.etag {
                    request = request.header(header::IF_NONE_MATCH, etag);
                }
                if let Some(date) = &v.last_modified {
                    request = request.header(header::IF_MODIFIED_SINCE, date);
                }
            }
            let mut response = request.send().await.map_err(classify)?;
            let status = response.status();
            if status.is_redirection() && status != reqwest::StatusCode::NOT_MODIFIED {
                let location = response
                    .headers()
                    .get(header::LOCATION)
                    .and_then(|v| v.to_str().ok())
                    .ok_or(FetchError::Invalid)?;
                // Resolve against the admitted URL, never the transport target.
                let next = current.join(location).map_err(|_| FetchError::Refused)?;
                current = admit(next.as_str()).ok_or(FetchError::Refused)?;
                continue;
            }
            if status == reqwest::StatusCode::NOT_MODIFIED {
                return if validators.is_some() {
                    Ok(Fetched::NotModified)
                } else {
                    Err(FetchError::Status(304))
                };
            }
            if status != reqwest::StatusCode::OK {
                return Err(FetchError::Status(status.as_u16()));
            }
            let headers = response.headers();
            if headers
                .get(header::CONTENT_ENCODING)
                .is_some_and(|v| !v.as_bytes().eq_ignore_ascii_case(b"identity"))
            {
                return Err(FetchError::Invalid);
            }
            let mime = declared(headers).ok_or(FetchError::Invalid)?;
            let expected = response.content_length();
            if expected.is_some_and(|n| n > MAX_IMAGE_BYTES as u64) {
                return Err(FetchError::TooLarge);
            }
            let validators = Validators {
                etag: validator(headers, header::ETAG, MAX_ETAG_BYTES),
                last_modified: validator(headers, header::LAST_MODIFIED, MAX_LAST_MODIFIED_BYTES),
            };
            let mut bytes = Vec::with_capacity(expected.unwrap_or(0) as usize);
            while let Some(chunk) = response.chunk().await.map_err(classify)? {
                if chunk.len() > MAX_IMAGE_BYTES - bytes.len() {
                    return Err(FetchError::TooLarge);
                }
                bytes.extend_from_slice(&chunk);
            }
            if expected.is_some_and(|n| n != bytes.len() as u64) {
                return Err(FetchError::Invalid);
            }
            // The declared type must match the bytes; a mislabelled body is not served.
            if sniff(&bytes) != Some(mime) {
                return Err(FetchError::Invalid);
            }
            return Ok(Fetched::Body(Body {
                bytes,
                mime,
                validators,
            }));
        }
        Err(FetchError::Refused)
    }
}

fn classify(error: reqwest::Error) -> FetchError {
    if error.is_timeout() {
        FetchError::Timeout
    } else {
        FetchError::Transport
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn production_admission_is_https_allowlisted_and_credential_free() {
        for good in [
            "https://image.tmdb.org/t/p/original/abc.jpg",
            "https://artworks.thetvdb.com/banners/posters/1-1.jpg",
            "https://assets.fanart.tv/fanart/movies/1/movieposter/a.jpg",
            "https://IMAGE.TMDB.ORG/t/p/w500/abc.jpg?x=1",
        ] {
            assert!(admit(good).is_some(), "{good}");
        }
        for bad in [
            "http://image.tmdb.org/t/p/original/abc.jpg",
            "https://image.tmdb.org:8443/a.jpg",
            "https://user@image.tmdb.org/a.jpg",
            "https://user:pw@image.tmdb.org/a.jpg",
            "https://image.tmdb.org/a.jpg#frag",
            "https://image.tmdb.org/",
            "https://image.tmdb.org.evil.example/a.jpg",
            "https://evilimage.tmdb.org/a.jpg",
            "https://127.0.0.1/a.jpg",
            "https://[::1]/a.jpg",
            "https://localhost/a.jpg",
            "https://image.tmdb.org/a b.jpg",
            "https://image.tmdb.org/a\n.jpg",
            "file:///etc/passwd",
            "ftp://image.tmdb.org/a.jpg",
            "",
        ] {
            assert!(admit(bad).is_none(), "{bad:?}");
        }
        for (raw, svg) in [
            ("https://image.tmdb.org/t/p/w500/logo.svg", true),
            ("https://image.tmdb.org/t/p/w500/logo.SVG?x=1", true),
            ("https://image.tmdb.org/t/p/w500/logo.svg.jpg", false),
            ("https://image.tmdb.org/t/p/w500/svg", false),
            ("https://image.tmdb.org/t/p/w500/a.jpg?f=.svg", false),
        ] {
            assert_eq!(is_svg(&admit(raw).unwrap()), svg, "{raw}");
        }
        let long = format!("https://image.tmdb.org/{}", "a".repeat(MAX_URL_BYTES));
        assert!(admit(&long).is_none());
    }

    #[test]
    fn production_transport_dials_the_admitted_url_unchanged() {
        let url = admit("https://image.tmdb.org/t/p/original/a.jpg?q=1").unwrap();
        assert_eq!(Transport::Direct.target(&url), Some(url.clone()));
        assert_eq!(
            Transport::LoopbackFixture(9).target(&url).unwrap().as_str(),
            "http://127.0.0.1:9/image.tmdb.org/t/p/original/a.jpg?q=1"
        );
    }

    #[test]
    fn envelope_detects_type_and_truncation() {
        let gif = [
            71u8, 73, 70, 56, 57, 97, 1, 0, 1, 0, 128, 0, 0, 0, 0, 0, 255, 255, 255, 44, 0, 0, 0,
            0, 1, 0, 1, 0, 0, 2, 2, 68, 1, 0, 59,
        ];
        assert_eq!(sniff(&gif), Some(GIF));
        assert_eq!(sniff(&gif[..gif.len() - 1]), None);
        let mut webp = b"RIFF\0\0\0\0WEBPVP8 ".to_vec();
        webp.extend_from_slice(&[0; 8]);
        let size = (webp.len() - 8) as u32;
        webp[4..8].copy_from_slice(&size.to_le_bytes());
        assert_eq!(sniff(&webp), Some(WEBP));
        webp.push(0);
        assert_eq!(sniff(&webp), None);
        assert_eq!(sniff(b"<html></html>"), None);
        assert_eq!(known_mime("image/svg+xml"), None);
    }
}
