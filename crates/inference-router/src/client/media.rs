//! Opt-in media inlining for upstreams that cannot fetch remote URLs.
//!
//! When a provider enables `inline_media`, the router fetches remote image,
//! video and file URLs and rewrites them to base64 before the upstream call.
//! Provider-side file ids are resolved through that provider's files API.

use std::collections::HashMap;
use std::future::Future;
use std::net::{IpAddr, Ipv4Addr};
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use base64::Engine as _;
use bytes::Bytes;
use inference_api::error::ApiError;
use inference_api::types::{
    ChatRequest, ContentPart, DecisionRequest, EmbeddingInput, EmbeddingRequest, FilePart,
    MessageContent,
};
use reqwest::header::{CONTENT_TYPE, LOCATION};
use reqwest::{Response, Url};
use serde_json::Value;

const DEFAULT_TIMEOUT: Duration = Duration::from_secs(30);
const DEFAULT_MAX_BYTES: usize = 20 * 1024 * 1024;
const DEFAULT_MAX_REDIRECTS: usize = 5;

/// Fetch policy shared by all providers. `allow_private` is deliberately a
/// host-level decision: enabling inlining on a provider must not also expose
/// loopback and private networks to API callers.
#[derive(Debug, Clone)]
pub struct MediaFetchOptions {
    pub allow_private: bool,
    pub timeout: Duration,
    pub max_bytes: usize,
    pub max_redirects: usize,
}

impl Default for MediaFetchOptions {
    fn default() -> Self {
        Self {
            allow_private: false,
            timeout: DEFAULT_TIMEOUT,
            max_bytes: DEFAULT_MAX_BYTES,
            max_redirects: DEFAULT_MAX_REDIRECTS,
        }
    }
}

/// A file downloaded from a provider's own files API.
#[derive(Debug, Clone)]
pub struct ProviderFile {
    pub bytes: Bytes,
    pub filename: Option<String>,
}

/// Provider-side file resolution, implemented by clients with a files API.
#[async_trait]
pub trait ProviderFiles: Send + Sync {
    async fn file_content(&self, file_id: &str, max_bytes: usize)
    -> Result<ProviderFile, ApiError>;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum MediaKind {
    Image,
    Video,
    File,
}

impl MediaKind {
    fn accepts(self, mime: &str) -> bool {
        match self {
            Self::Image => mime.starts_with("image/"),
            Self::Video => mime.starts_with("video/"),
            Self::File => true,
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Image => "image",
            Self::Video => "video",
            Self::File => "file",
        }
    }
}

#[derive(Debug)]
struct FetchedMedia {
    mime: String,
    bytes: Bytes,
}

impl FetchedMedia {
    fn data_url(&self) -> String {
        format!(
            "data:{};base64,{}",
            self.mime,
            base64::engine::general_purpose::STANDARD.encode(&self.bytes)
        )
    }

    fn base64(&self) -> String {
        base64::engine::general_purpose::STANDARD.encode(&self.bytes)
    }
}

type UrlCache = HashMap<(String, MediaKind), Arc<FetchedMedia>>;
type FileCache = HashMap<String, Arc<ProviderFile>>;

/// Rewrites remote media in canonical requests.
pub struct MediaInliner {
    http: reqwest::Client,
    options: MediaFetchOptions,
}

impl MediaInliner {
    pub fn new(options: MediaFetchOptions) -> Result<Self, ApiError> {
        let http = reqwest::Client::builder()
            .timeout(options.timeout)
            .redirect(reqwest::redirect::Policy::none())
            .user_agent(concat!("inference-router/", env!("CARGO_PKG_VERSION")))
            .build()
            .map_err(|error| {
                ApiError::internal(format!("could not build media fetch client: {error}"))
            })?;
        Ok(Self { http, options })
    }

    pub async fn inline_chat(
        &self,
        request: &mut ChatRequest,
        files: Option<&dyn ProviderFiles>,
    ) -> Result<(), ApiError> {
        let mut urls = UrlCache::new();
        let mut file_ids = FileCache::new();
        for message in &mut request.messages {
            let Some(MessageContent::Parts(parts)) = &mut message.content else {
                continue;
            };
            for part in parts {
                match part {
                    ContentPart::ImageUrl { image_url } => {
                        self.inline_url(&mut image_url.url, MediaKind::Image, &mut urls)
                            .await?;
                    }
                    ContentPart::VideoUrl { video_url } => {
                        if let Some(mime) = self
                            .inline_url(&mut video_url.url, MediaKind::Video, &mut urls)
                            .await?
                            && video_url.mime_type.is_none()
                        {
                            video_url.mime_type = Some(mime);
                        }
                    }
                    ContentPart::File { file } => {
                        self.inline_file(file, files, &mut urls, &mut file_ids)
                            .await?;
                    }
                    _ => {}
                }
            }
        }
        Ok(())
    }

    pub async fn inline_embeddings(&self, request: &mut EmbeddingRequest) -> Result<(), ApiError> {
        let EmbeddingInput::Content(items) = &mut request.input else {
            return Ok(());
        };
        let mut urls = UrlCache::new();
        for item in items {
            self.inline_embedding_json(item, &mut urls).await?;
        }
        Ok(())
    }

    pub async fn inline_decision(&self, request: &mut DecisionRequest) -> Result<(), ApiError> {
        let mut urls = UrlCache::new();
        for value in &mut request.images {
            self.inline_decision_json(value, MediaKind::Image, &mut urls)
                .await?;
        }
        for value in &mut request.videos {
            self.inline_decision_json(value, MediaKind::Video, &mut urls)
                .await?;
        }
        Ok(())
    }

    async fn inline_file(
        &self,
        file: &mut FilePart,
        resolver: Option<&dyn ProviderFiles>,
        urls: &mut UrlCache,
        files: &mut FileCache,
    ) -> Result<(), ApiError> {
        if let Some(data) = &mut file.file_data
            && !data.trim().is_empty()
        {
            if let Some(payload) = data_url_payload(data) {
                // File parts carry bare base64 on the OpenAI wire shape.
                *data = payload.to_string();
            } else if is_remote_url(data) {
                let media = self.fetch_cached(data, MediaKind::File, urls).await?;
                *data = media.base64();
            }
            return Ok(());
        }
        let Some(file_id) = file.file_id.clone().filter(|id| !id.is_empty()) else {
            return Ok(());
        };
        // Anthropic URL document sources arrive as `file_id` holding a URL.
        if is_remote_url(&file_id) {
            let media = self.fetch_cached(&file_id, MediaKind::File, urls).await?;
            file.file_data = Some(media.base64());
            file.file_id = None;
            return Ok(());
        }
        let Some(resolver) = resolver else {
            // Providers without a files API keep the id; their client reports
            // the unsupported file part.
            return Ok(());
        };
        let content = if let Some(content) = files.get(&file_id) {
            content.clone()
        } else {
            let downloaded = tokio::time::timeout(
                self.options.timeout,
                resolver.file_content(&file_id, self.options.max_bytes),
            )
            .await
            .map_err(|_| ApiError::timeout("provider file download timed out"))??;
            let content = Arc::new(downloaded);
            files.insert(file_id.clone(), content.clone());
            content
        };
        file.file_data = Some(base64::engine::general_purpose::STANDARD.encode(&content.bytes));
        if file.filename.as_deref().is_none_or(str::is_empty) {
            file.filename = content.filename.clone().or(Some(file_id));
        }
        file.file_id = None;
        Ok(())
    }

    async fn inline_url(
        &self,
        slot: &mut String,
        kind: MediaKind,
        cache: &mut UrlCache,
    ) -> Result<Option<String>, ApiError> {
        if !is_remote_url(slot) {
            return Ok(None);
        }
        let media = self.fetch_cached(slot, kind, cache).await?;
        *slot = media.data_url();
        Ok(Some(media.mime.clone()))
    }

    async fn fetch_cached(
        &self,
        raw: &str,
        kind: MediaKind,
        cache: &mut UrlCache,
    ) -> Result<Arc<FetchedMedia>, ApiError> {
        if let Some(media) = cache.get(&(raw.to_string(), kind)) {
            return Ok(media.clone());
        }
        let media = Arc::new(self.fetch(raw, kind).await?);
        cache.insert((raw.to_string(), kind), media.clone());
        Ok(media)
    }

    async fn fetch(&self, raw: &str, kind: MediaKind) -> Result<FetchedMedia, ApiError> {
        let mut url = Url::parse(raw).map_err(|_| {
            ApiError::invalid_request("media URL is not a valid http(s) URL").with_param("url")
        })?;
        let mut redirects = 0;
        loop {
            self.validate_url(&url).await?;
            let response = self.http.get(url.clone()).send().await.map_err(|error| {
                if error.is_timeout() {
                    ApiError::timeout(format!("media fetch from {} timed out", safe_url(&url)))
                } else {
                    ApiError::upstream(format!("media fetch from {} failed", safe_url(&url)))
                }
            })?;
            let status = response.status();
            if status.is_redirection() {
                if redirects >= self.options.max_redirects {
                    return Err(ApiError::invalid_request(
                        "media URL redirected too many times",
                    ));
                }
                let location = response
                    .headers()
                    .get(LOCATION)
                    .and_then(|value| value.to_str().ok())
                    .ok_or_else(|| {
                        ApiError::invalid_request("media redirect has no Location header")
                    })?;
                url = url.join(location).map_err(|_| {
                    ApiError::invalid_request("media redirect location is not a valid URL")
                })?;
                redirects += 1;
                continue;
            }
            if !status.is_success() {
                let message = format!("media URL {} returned {status}", safe_url(&url));
                return Err(if status.is_server_error() {
                    ApiError::upstream(message)
                } else {
                    ApiError::invalid_request(message)
                });
            }
            let content_type = response
                .headers()
                .get(CONTENT_TYPE)
                .and_then(|value| value.to_str().ok())
                .map(str::to_string);
            let bytes = read_body_limited(response, self.options.max_bytes).await?;
            let mime = resolve_mime(content_type.as_deref(), &url, &bytes, kind)?;
            return Ok(FetchedMedia { mime, bytes });
        }
    }

    async fn validate_url(&self, url: &Url) -> Result<(), ApiError> {
        if !matches!(url.scheme(), "http" | "https") {
            return Err(ApiError::invalid_request(
                "media URL must use http or https",
            ));
        }
        if !url.username().is_empty() || url.password().is_some() {
            return Err(ApiError::invalid_request(
                "media URL must not contain credentials",
            ));
        }
        let Some(host) = url.host_str().filter(|host| !host.is_empty()) else {
            return Err(ApiError::invalid_request("media URL has no host"));
        };
        if self.options.allow_private {
            return Ok(());
        }
        let lower = host.to_ascii_lowercase();
        if lower == "localhost" || lower.ends_with(".localhost") {
            return Err(ApiError::invalid_request(format!(
                "media URL host {host} is not allowed"
            )));
        }
        let literal = host.trim_start_matches('[').trim_end_matches(']');
        if let Ok(ip) = literal.parse::<IpAddr>() {
            if is_blocked_ip(ip) {
                return Err(ApiError::invalid_request(format!(
                    "media URL host {host} is not allowed"
                )));
            }
            return Ok(());
        }
        let port = url.port_or_known_default().unwrap_or(443);
        let mut addresses =
            tokio::time::timeout(self.options.timeout, tokio::net::lookup_host((host, port)))
                .await
                .map_err(|_| {
                    ApiError::timeout(format!("media URL host {host} did not resolve in time"))
                })?
                .map_err(|_| {
                    ApiError::invalid_request(format!("media URL host {host} did not resolve"))
                })?;
        let mut found = false;
        for address in &mut addresses {
            found = true;
            if is_blocked_ip(address.ip()) {
                return Err(ApiError::invalid_request(format!(
                    "media URL host {host} is not allowed"
                )));
            }
        }
        if !found {
            return Err(ApiError::invalid_request(format!(
                "media URL host {host} did not resolve"
            )));
        }
        Ok(())
    }

    async fn inline_embedding_json(
        &self,
        value: &mut Value,
        cache: &mut UrlCache,
    ) -> Result<(), ApiError> {
        let mut stack = vec![value];
        while let Some(current) = stack.pop() {
            match current {
                Value::Object(map) => {
                    if let Some(child) = map.get_mut("image_url") {
                        self.inline_part_value(child, MediaKind::Image, cache)
                            .await?;
                    }
                    if let Some(child) = map.get_mut("video_url") {
                        self.inline_part_value(child, MediaKind::Video, cache)
                            .await?;
                    }
                    for child in map.values_mut() {
                        stack.push(child);
                    }
                }
                Value::Array(items) => {
                    for item in items {
                        stack.push(item);
                    }
                }
                _ => {}
            }
        }
        Ok(())
    }

    async fn inline_part_value(
        &self,
        value: &mut Value,
        kind: MediaKind,
        cache: &mut UrlCache,
    ) -> Result<(), ApiError> {
        match value {
            Value::String(url) => {
                self.inline_url(url, kind, cache).await?;
            }
            Value::Object(map) => {
                if let Some(Value::String(url)) = map.get_mut("url") {
                    self.inline_url(url, kind, cache).await?;
                }
            }
            _ => {}
        }
        Ok(())
    }

    async fn inline_decision_json(
        &self,
        value: &mut Value,
        kind: MediaKind,
        cache: &mut UrlCache,
    ) -> Result<(), ApiError> {
        self.inline_decision_node(value, kind, true, cache).await
    }

    fn inline_decision_node<'a>(
        &'a self,
        value: &'a mut Value,
        kind: MediaKind,
        top_level: bool,
        cache: &'a mut UrlCache,
    ) -> Pin<Box<dyn Future<Output = Result<(), ApiError>> + Send + 'a>> {
        Box::pin(async move {
            match value {
                Value::String(url) if top_level => {
                    self.inline_url(url, kind, cache).await?;
                }
                Value::Object(map) => {
                    for key in ["url", "image_url", "video_url"] {
                        if let Some(child) = map.get_mut(key) {
                            self.inline_decision_node(child, kind, true, cache).await?;
                        }
                    }
                    for (key, child) in map.iter_mut() {
                        if !matches!(key.as_str(), "url" | "image_url" | "video_url") {
                            self.inline_decision_node(child, kind, false, cache).await?;
                        }
                    }
                }
                Value::Array(items) => {
                    for item in items {
                        self.inline_decision_node(item, kind, top_level, cache)
                            .await?;
                    }
                }
                _ => {}
            }
            Ok(())
        })
    }
}

/// Read a response body while enforcing `max_bytes`.
pub(crate) async fn read_body_limited(
    mut response: Response,
    max_bytes: usize,
) -> Result<Bytes, ApiError> {
    if let Some(length) = response.content_length()
        && length > max_bytes as u64
    {
        return Err(ApiError::invalid_request(format!(
            "media exceeds the {max_bytes} byte limit"
        )));
    }
    let mut body = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|error| ApiError::upstream(format!("could not read media: {error}")))?
    {
        if body.len().saturating_add(chunk.len()) > max_bytes {
            return Err(ApiError::invalid_request(format!(
                "media exceeds the {max_bytes} byte limit"
            )));
        }
        body.extend_from_slice(&chunk);
    }
    Ok(Bytes::from(body))
}

/// Validate an upstream file id before putting it into a files API path.
pub(crate) fn validate_file_id(file_id: &str) -> Result<(), ApiError> {
    if file_id.is_empty()
        || file_id.len() > 256
        || !file_id
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || ch == '-' || ch == '_')
    {
        return Err(ApiError::invalid_request("invalid provider file id").with_param("file_id"));
    }
    Ok(())
}

/// Extract a plain `filename=` value from a Content-Disposition header.
pub(crate) fn filename_from_disposition(value: &str) -> Option<String> {
    for part in value.split(';').map(str::trim) {
        if let Some(rest) = part.strip_prefix("filename*=") {
            let value = rest.rsplit("''").next().unwrap_or(rest);
            return Some(value.trim_matches('"').to_string());
        }
        if let Some(rest) = part.strip_prefix("filename=") {
            return Some(rest.trim_matches('"').to_string());
        }
    }
    None
}

fn is_remote_url(value: &str) -> bool {
    Url::parse(value)
        .map(|url| matches!(url.scheme(), "http" | "https"))
        .unwrap_or(false)
}

fn data_url_payload(value: &str) -> Option<&str> {
    let rest = value.strip_prefix("data:")?;
    let (_, payload) = rest.split_once(";base64,")?;
    (!payload.is_empty()).then_some(payload)
}

fn safe_url(url: &Url) -> String {
    format!(
        "{}://{}{}",
        url.scheme(),
        url.host_str().unwrap_or("unknown"),
        url.path()
    )
}

fn is_blocked_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(ip) => is_blocked_v4(ip),
        IpAddr::V6(ip) => {
            if let Some(mapped) = ip.to_ipv4_mapped() {
                return is_blocked_v4(mapped);
            }
            ip.is_loopback()
                || ip.is_unspecified()
                || ip.is_unique_local()
                || ip.is_unicast_link_local()
                || ip.is_multicast()
        }
    }
}

fn is_blocked_v4(ip: Ipv4Addr) -> bool {
    let octets = ip.octets();
    ip.is_private()
        || ip.is_loopback()
        || ip.is_link_local()
        || ip.is_unspecified()
        || ip.is_broadcast()
        || ip.is_multicast()
        || octets[0] == 0
        || (octets[0] == 100 && (64..=127).contains(&octets[1]))
        || (octets[0] == 198 && matches!(octets[1], 18 | 19))
        || (octets[0] == 192 && octets[1] == 0 && matches!(octets[2], 0 | 2))
        || (octets[0] == 198 && octets[1] == 51 && octets[2] == 100)
        || (octets[0] == 203 && octets[1] == 0 && octets[2] == 113)
        || octets[0] >= 240
        || (octets[0] == 169 && octets[1] == 254)
}

fn resolve_mime(
    header: Option<&str>,
    url: &Url,
    bytes: &[u8],
    kind: MediaKind,
) -> Result<String, ApiError> {
    let normalized = header
        .map(|value| {
            value
                .split(';')
                .next()
                .unwrap_or("")
                .trim()
                .to_ascii_lowercase()
        })
        .filter(|value| !value.is_empty());
    if let Some(mime) = normalized.as_deref() {
        if kind.accepts(mime) {
            return Ok(mime.to_string());
        }
        // A declared non-media type is not overridden by a URL extension, but
        // sniffing catches servers that label real images as octet-stream.
        if mime != "application/octet-stream"
            && mime != "binary/octet-stream"
            && let Some(sniffed) = sniff_mime(bytes)
            && kind.accepts(sniffed)
        {
            return Ok(sniffed.to_string());
        }
        if mime != "application/octet-stream" && mime != "binary/octet-stream" {
            return Err(unsupported_media(url, kind));
        }
    }
    if let Some(mime) = sniff_mime(bytes)
        && kind.accepts(mime)
    {
        return Ok(mime.to_string());
    }
    if let Some(mime) = mime_from_path(url.path())
        && kind.accepts(mime)
    {
        return Ok(mime.to_string());
    }
    if kind == MediaKind::File {
        return Ok("application/octet-stream".to_string());
    }
    Err(unsupported_media(url, kind))
}

fn unsupported_media(url: &Url, kind: MediaKind) -> ApiError {
    ApiError::invalid_request(format!(
        "media URL {} is not a supported {} file",
        safe_url(url),
        kind.label()
    ))
}

fn sniff_mime(bytes: &[u8]) -> Option<&'static str> {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        return Some("image/png");
    }
    if bytes.starts_with(&[0xff, 0xd8, 0xff]) {
        return Some("image/jpeg");
    }
    if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        return Some("image/gif");
    }
    if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        return Some("image/webp");
    }
    if bytes.starts_with(b"BM") {
        return Some("image/bmp");
    }
    if bytes.starts_with(b"II*\0") || bytes.starts_with(b"MM\0*") {
        return Some("image/tiff");
    }
    if bytes.len() >= 12 && &bytes[4..8] == b"ftyp" {
        return match &bytes[8..12] {
            b"avif" | b"avis" => Some("image/avif"),
            b"heic" | b"heix" | b"hevc" | b"hevx" | b"mif1" | b"msf1" => Some("image/heic"),
            b"qt  " => Some("video/quicktime"),
            _ => Some("video/mp4"),
        };
    }
    None
}

fn mime_from_path(path: &str) -> Option<&'static str> {
    let extension = path.rsplit('.').next()?.to_ascii_lowercase();
    match extension.as_str() {
        "png" => Some("image/png"),
        "jpg" | "jpeg" => Some("image/jpeg"),
        "gif" => Some("image/gif"),
        "webp" => Some("image/webp"),
        "bmp" => Some("image/bmp"),
        "tif" | "tiff" => Some("image/tiff"),
        "avif" => Some("image/avif"),
        "svg" => Some("image/svg+xml"),
        "mp4" | "m4v" => Some("video/mp4"),
        "webm" => Some("video/webm"),
        "mov" => Some("video/quicktime"),
        "mkv" => Some("video/x-matroska"),
        "ogv" => Some("video/ogg"),
        "avi" => Some("video/x-msvideo"),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn localhost_and_private_literals_are_blocked() {
        assert!(is_blocked_ip("127.0.0.1".parse().unwrap()));
        assert!(is_blocked_ip("10.0.0.1".parse().unwrap()));
        assert!(is_blocked_ip("192.168.1.1".parse().unwrap()));
        assert!(is_blocked_ip("169.254.1.1".parse().unwrap()));
        assert!(is_blocked_ip("::1".parse().unwrap()));
        assert!(!is_blocked_ip("8.8.8.8".parse().unwrap()));
    }

    #[test]
    fn mime_sniffing_covers_common_images() {
        assert_eq!(sniff_mime(b"\x89PNG\r\n\x1a\n"), Some("image/png"));
        assert_eq!(sniff_mime(&[0xff, 0xd8, 0xff, 0xe0]), Some("image/jpeg"));
        assert_eq!(sniff_mime(b"BM...."), Some("image/bmp"));
    }

    #[test]
    fn file_ids_reject_path_characters() {
        assert!(validate_file_id("file-abc_123").is_ok());
        assert!(validate_file_id("../etc/passwd").is_err());
        assert!(validate_file_id("").is_err());
    }
}
