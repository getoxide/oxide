//! GitHub image & avatar fetching cache (`Core::fetch_github_image`) and redesigned Image Lightbox.

use std::cell::Cell;
use std::collections::{HashMap, VecDeque};
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use base64::Engine as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::dialog::{DialogEntrance, DialogId};
use gpui_kit::component::{
    ActiveTheme as _, Icon, IconName, Sizable as _, StyledExt as _, WindowExt as _, h_flex, v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    App, AppContext as _, Context, Entity, Global, Image, ImageFormat, InteractiveElement as _,
    IntoElement, ParentElement as _, Render, RenderImage, SharedString, Styled as _, Task,
    TestSupportExt as _, Window, div, px, rems,
};
use oxide_core::SignedImage;

use crate::assets::LucideIcon;
use crate::bridge::CoreGlobal;
use crate::links::open_external_link;
use crate::theme::OxideTheme;
use crate::widgets::image_inspection::ImageInspectionState;
pub use crate::widgets::image_inspection::zoom_around_cursor;

/// Maximum concurrent `fetch_github_image` calls (each holds a blocking thread & HTTP request).
pub const MAX_IMAGE_FETCHES: usize = 4;
const MAX_CACHE_BYTES: usize = 48 * 1024 * 1024;
pub const MAX_FAILED_ENTRIES: usize = 512;
const NOTIFY_COALESCE_WINDOW: Duration = Duration::from_millis(40);

const IMAGE_HOSTS: &[&str] = &[
    "user-images.githubusercontent.com",
    "private-user-images.githubusercontent.com",
    "raw.githubusercontent.com",
    "camo.githubusercontent.com",
    "avatars.githubusercontent.com",
    "objects.githubusercontent.com",
    "media.githubusercontent.com",
    "release-assets.githubusercontent.com",
];

pub type DecodedImage = (Arc<Image>, usize, Option<(u32, u32)>);

#[derive(Clone)]
pub enum ImageEntry {
    Loading,
    Loaded {
        image: Arc<Image>,
        bytes_len: usize,
        natural_size: Option<(u32, u32)>,
    },
    Failed,
}

#[derive(Clone)]
enum FetchSource {
    ImageUrl(String),
    Avatar { login: String, size_px: u32 },
}

#[derive(Clone)]
struct PendingFetch {
    target: oxide_core::GithubTarget,
    cache_key: String,
    source: FetchSource,
}

/// Global retained cache of GitHub images and avatars decoded from `Core::fetch_github_image`.
pub struct GithubImageCache {
    entries: HashMap<String, ImageEntry>,
    order: VecDeque<String>,
    failed_order: VecDeque<String>,
    total_bytes: usize,
    in_flight: usize,
    queue: VecDeque<PendingFetch>,
    last_notify: Option<Instant>,
    _notify_task: Option<Task<()>>,
}

/// Global wrapper holding the retained [`GithubImageCache`] entity.
pub struct GithubImageCacheGlobal(pub Entity<GithubImageCache>);

impl Global for GithubImageCacheGlobal {}

impl GithubImageCache {
    pub fn init(cx: &mut App) -> GithubImageCacheGlobal {
        GithubImageCacheGlobal(cx.new(|_| Self::new()))
    }

    pub fn try_entity(cx: &App) -> Option<Entity<Self>> {
        cx.try_global::<GithubImageCacheGlobal>()
            .map(|g| g.0.clone())
    }

    pub fn new() -> Self {
        Self {
            entries: HashMap::new(),
            order: VecDeque::new(),
            failed_order: VecDeque::new(),
            total_bytes: 0,
            in_flight: 0,
            queue: VecDeque::new(),
            last_notify: None,
            _notify_task: None,
        }
    }

    pub fn get(&self, key: &str) -> Option<&ImageEntry> {
        self.entries.get(key)
    }

    pub fn retry(
        &mut self,
        project_id: u32,
        cache_key: String,
        fetch_url: String,
        cx: &mut Context<Self>,
    ) {
        self.retry_for_target(
            oxide_core::GithubTarget::Project(project_id),
            cache_key,
            fetch_url,
            cx,
        );
    }

    pub fn retry_for_target(
        &mut self,
        target: oxide_core::GithubTarget,
        cache_key: String,
        fetch_url: String,
        cx: &mut Context<Self>,
    ) {
        if matches!(self.entries.get(&cache_key), Some(ImageEntry::Failed)) {
            self.entries.remove(&cache_key);
            if let Some(pos) = self.failed_order.iter().position(|k| k == &cache_key) {
                self.failed_order.remove(pos);
            }
        }
        self.request_for_target(target, cache_key, fetch_url, cx);
    }

    pub fn request(
        &mut self,
        project_id: u32,
        cache_key: String,
        fetch_url: String,
        cx: &mut Context<Self>,
    ) {
        self.request_for_target(
            oxide_core::GithubTarget::Project(project_id),
            cache_key,
            fetch_url,
            cx,
        );
    }

    pub fn request_for_target(
        &mut self,
        target: oxide_core::GithubTarget,
        cache_key: String,
        fetch_url: String,
        cx: &mut Context<Self>,
    ) {
        self.enqueue(target, cache_key, FetchSource::ImageUrl(fetch_url), cx);
    }

    pub fn request_avatar(
        &mut self,
        project_id: u32,
        cache_key: String,
        login: String,
        size_px: u32,
        cx: &mut Context<Self>,
    ) {
        self.request_avatar_for_target(
            oxide_core::GithubTarget::Project(project_id),
            cache_key,
            login,
            size_px,
            cx,
        );
    }

    pub fn request_avatar_for_target(
        &mut self,
        target: oxide_core::GithubTarget,
        cache_key: String,
        login: String,
        size_px: u32,
        cx: &mut Context<Self>,
    ) {
        self.enqueue(
            target,
            cache_key,
            FetchSource::Avatar { login, size_px },
            cx,
        );
    }

    fn enqueue(
        &mut self,
        target: oxide_core::GithubTarget,
        cache_key: String,
        source: FetchSource,
        cx: &mut Context<Self>,
    ) {
        if self.entries.contains_key(&cache_key) {
            return;
        }
        self.entries.insert(cache_key.clone(), ImageEntry::Loading);
        self.queue.push_back(PendingFetch {
            target,
            cache_key,
            source,
        });
        self.pump(cx);
    }

    fn pump(&mut self, cx: &mut Context<Self>) {
        while self.in_flight < MAX_IMAGE_FETCHES {
            let Some(req) = self.queue.pop_front() else {
                break;
            };
            self.in_flight += 1;
            let core = Arc::clone(&CoreGlobal::read(cx).core);
            cx.spawn(async move |weak, cx| {
                let source = req.source.clone();
                let target = req.target.clone();
                let decoded = cx
                    .background_executor()
                    .spawn(async move {
                        let data_url = match &source {
                            FetchSource::ImageUrl(fetch_url) => core
                                .fetch_github_image_for_target(&target, fetch_url)
                                .ok()?,
                            FetchSource::Avatar { login, size_px } => core
                                .fetch_github_avatar_for_target(&target, login, *size_px)
                                .ok()?,
                        };
                        decode_data_url_image_with_meta(&data_url)
                    })
                    .await;

                let _updated = weak.update(cx, |this, cx| {
                    this.in_flight = this.in_flight.saturating_sub(1);
                    this.record_fetched_entry(req.cache_key, decoded, cx);
                    this.pump(cx);
                });
            })
            .detach();
        }
    }

    /// Records a completed image/avatar fetch and coalesces observer notifications.
    pub fn record_fetched_entry(
        &mut self,
        key: String,
        decoded: Option<DecodedImage>,
        cx: &mut Context<Self>,
    ) {
        if let Some((image, bytes_len, natural_size)) = decoded {
            self.insert_loaded(key, image, bytes_len, natural_size);
        } else {
            self.insert_failed(key);
        }
        self.schedule_notify(cx);
    }

    fn schedule_notify(&mut self, cx: &mut Context<Self>) {
        let drained = self.in_flight == 0 && self.queue.is_empty();
        let since_last = self.last_notify.map(|t| t.elapsed());
        if drained && since_last.is_none_or(|d| d >= NOTIFY_COALESCE_WINDOW) {
            self._notify_task = None;
            self.last_notify = Some(Instant::now());
            cx.notify();
            return;
        }
        if self._notify_task.is_none() {
            let delay = if drained {
                NOTIFY_COALESCE_WINDOW.saturating_sub(since_last.unwrap_or_default())
            } else {
                NOTIFY_COALESCE_WINDOW
            };
            self._notify_task = Some(cx.spawn(async move |weak, cx| {
                cx.background_executor().timer(delay).await;
                let _updated = weak.update(cx, |this, cx| {
                    this._notify_task = None;
                    this.last_notify = Some(Instant::now());
                    cx.notify();
                });
            }));
        }
    }

    fn insert_failed(&mut self, key: String) {
        if let Some(pos) = self.failed_order.iter().position(|k| k == &key) {
            self.failed_order.remove(pos);
        }
        self.failed_order.push_back(key.clone());
        self.entries.insert(key, ImageEntry::Failed);
        while self.failed_order.len() > MAX_FAILED_ENTRIES {
            let Some(oldest) = self.failed_order.pop_front() else {
                break;
            };
            if matches!(self.entries.get(&oldest), Some(ImageEntry::Failed)) {
                self.entries.remove(&oldest);
            }
        }
    }

    fn insert_loaded(
        &mut self,
        key: String,
        image: Arc<Image>,
        bytes_len: usize,
        natural_size: Option<(u32, u32)>,
    ) {
        while self.total_bytes + bytes_len > MAX_CACHE_BYTES {
            let Some(oldest) = self.order.pop_front() else {
                break;
            };
            if let Some(ImageEntry::Loaded { bytes_len: old, .. }) = self.entries.remove(&oldest) {
                self.total_bytes = self.total_bytes.saturating_sub(old);
            }
        }
        self.total_bytes += bytes_len;
        self.order.push_back(key.clone());
        self.entries.insert(
            key,
            ImageEntry::Loaded {
                image,
                bytes_len,
                natural_size,
            },
        );
    }
}

impl Default for GithubImageCache {
    fn default() -> Self {
        Self::new()
    }
}

/// Requests an image into the global [`GithubImageCache`] without calling `cx.notify()` synchronously.
pub fn request_cached_image(project_id: u32, cache_key: String, fetch_url: String, cx: &mut App) {
    request_cached_image_for_target(
        oxide_core::GithubTarget::Project(project_id),
        cache_key,
        fetch_url,
        cx,
    );
}

/// Requests an image for `target` into the global [`GithubImageCache`].
pub fn request_cached_image_for_target(
    target: oxide_core::GithubTarget,
    cache_key: String,
    fetch_url: String,
    cx: &mut App,
) {
    if let Some(cache) = GithubImageCache::try_entity(cx) {
        cache.update(cx, |c, cx| {
            c.request_for_target(target, cache_key, fetch_url, cx)
        });
    }
}

/// Retries a failed image load in the global [`GithubImageCache`].
pub fn retry_cached_image(project_id: u32, cache_key: String, fetch_url: String, cx: &mut App) {
    retry_cached_image_for_target(
        oxide_core::GithubTarget::Project(project_id),
        cache_key,
        fetch_url,
        cx,
    );
}

/// Retries a failed image load for `target` in the global [`GithubImageCache`].
pub fn retry_cached_image_for_target(
    target: oxide_core::GithubTarget,
    cache_key: String,
    fetch_url: String,
    cx: &mut App,
) {
    if let Some(cache) = GithubImageCache::try_entity(cx) {
        cache.update(cx, |c, cx| {
            c.retry_for_target(target, cache_key, fetch_url, cx)
        });
    }
}

/// Builds the GitHub avatar URL (`https://avatars.githubusercontent.com/<login>?size=<px>`).
/// Computes `(cache_key, initial)` for a GitHub user or GitHub App bot (`app/<slug>` or
/// `<slug>[bot]`) avatar, keeping bot keys distinct from regular user keys of the same slug.
pub fn avatar_cache_key(login: &str, size_px: u32) -> Option<(String, String)> {
    let trimmed = login.trim();
    let (kind, clean) = if let Some(slug) = trimmed.strip_prefix("app/") {
        ("bot", slug)
    } else if let Some(slug) = trimmed.strip_suffix("[bot]") {
        ("bot", slug)
    } else {
        ("user", trimmed)
    };
    if clean.is_empty()
        || !clean
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_' || b == b'.')
    {
        return None;
    }
    let initial = clean
        .chars()
        .next()
        .map(|c| c.to_uppercase().collect::<String>())
        .unwrap_or_else(|| "?".to_string());
    let key = format!("avatar:{kind}:{clean}:{}", size_px.max(16));
    Some((key, initial))
}

/// Requests a GitHub user or bot avatar into [`GithubImageCache`] via `Core::fetch_github_avatar`.
pub fn request_cached_avatar(
    project_id: u32,
    cache_key: String,
    login: String,
    size_px: u32,
    cx: &mut App,
) {
    request_cached_avatar_for_target(
        oxide_core::GithubTarget::Project(project_id),
        cache_key,
        login,
        size_px,
        cx,
    );
}

/// Requests a GitHub user or bot avatar for `target` into [`GithubImageCache`].
pub fn request_cached_avatar_for_target(
    target: oxide_core::GithubTarget,
    cache_key: String,
    login: String,
    size_px: u32,
    cx: &mut App,
) {
    if let Some(cache) = GithubImageCache::try_entity(cx) {
        cache.update(cx, |this, cx| {
            this.request_avatar_for_target(target, cache_key, login, size_px, cx);
        });
    }
}

/// Whether `Core::fetch_github_image` allows loading `url`.
pub fn is_github_image_url(raw: &str) -> bool {
    let Ok(parsed) = url::Url::parse(raw) else {
        return false;
    };
    if parsed.scheme() != "https"
        || !parsed.username().is_empty()
        || parsed.password().is_some()
        || parsed.port().is_some()
    {
        return false;
    }
    let Some(host) = parsed.host_str() else {
        return false;
    };
    if host == "github.com" {
        let segments: Vec<&str> = parsed
            .path_segments()
            .map(Iterator::collect)
            .unwrap_or_default();
        return matches!(
            segments.as_slice(),
            ["user-attachments", kind, ..] if !kind.is_empty()
        ) || matches!(
            segments.as_slice(),
            [owner, repo, "assets" | "raw", first, ..]
                if !owner.is_empty() && !repo.is_empty() && !first.is_empty()
        );
    }
    IMAGE_HOSTS.contains(&host)
}

fn is_uuid_like(s: &str) -> bool {
    let bytes = s.as_bytes();
    if bytes.len() != 36 {
        return false;
    }
    bytes.iter().enumerate().all(|(i, &b)| match i {
        8 | 13 | 18 | 23 => b == b'-',
        _ => b.is_ascii_hexdigit(),
    })
}

/// Extracts the lowercase UUID of a GitHub user attachment or repository asset URL.
pub fn github_asset_id(raw: &str) -> Option<String> {
    let parsed = url::Url::parse(raw).ok()?;
    if parsed.scheme() != "https" || parsed.host_str() != Some("github.com") {
        return None;
    }
    let segments: Vec<&str> = parsed.path_segments()?.collect();
    let id = match segments.as_slice() {
        ["user-attachments", "assets", uuid] => *uuid,
        [_, _, "assets", _, uuid] => *uuid,
        _ => return None,
    };
    is_uuid_like(id).then(|| id.to_ascii_lowercase())
}

/// Resolves `url` to a short-lived signed URL when `signed` contains its asset UUID.
pub fn resolve_signed_url<'a>(url: &'a str, signed: &'a [SignedImage]) -> &'a str {
    let Some(asset_id) = github_asset_id(url) else {
        return url;
    };
    signed
        .iter()
        .find(|s| s.asset_id.eq_ignore_ascii_case(&asset_id))
        .map(|s| s.signed_url.as_str())
        .unwrap_or(url)
}

fn read_u16(bytes: &[u8], offset: usize, little_endian: bool) -> Option<u16> {
    let raw: [u8; 2] = bytes.get(offset..offset.checked_add(2)?)?.try_into().ok()?;
    Some(if little_endian {
        u16::from_le_bytes(raw)
    } else {
        u16::from_be_bytes(raw)
    })
}

fn read_u32(bytes: &[u8], offset: usize, little_endian: bool) -> Option<u32> {
    let raw: [u8; 4] = bytes.get(offset..offset.checked_add(4)?)?.try_into().ok()?;
    Some(if little_endian {
        u32::from_le_bytes(raw)
    } else {
        u32::from_be_bytes(raw)
    })
}

fn parse_bmp_dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    if bytes.get(0..2)? != b"BM" {
        return None;
    }
    let dib_size = read_u32(bytes, 14, true)?;
    let (width, height) = if dib_size == 12 {
        (
            u32::from(read_u16(bytes, 18, true)?),
            u32::from(read_u16(bytes, 20, true)?),
        )
    } else if dib_size >= 40 {
        let raw: [u8; 4] = bytes.get(18..22)?.try_into().ok()?;
        let width = i32::from_le_bytes(raw).unsigned_abs();
        let raw: [u8; 4] = bytes.get(22..26)?.try_into().ok()?;
        let height = i32::from_le_bytes(raw).unsigned_abs();
        (width, height)
    } else {
        return None;
    };
    (width > 0 && height > 0).then_some((width, height))
}

fn parse_ico_dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    if read_u16(bytes, 0, true)? != 0 || read_u16(bytes, 2, true)? != 1 {
        return None;
    }
    let count = usize::from(read_u16(bytes, 4, true)?);
    let directory_end = 6usize.checked_add(count.checked_mul(16)?)?;
    if count == 0 || directory_end > bytes.len() {
        return None;
    }
    let mut best: Option<((u16, u32), (u32, u32))> = None;
    for index in 0..count {
        let offset = 6 + index * 16;
        let width = u32::from(match bytes.get(offset).copied()? {
            0 => 256,
            width => u16::from(width),
        });
        let height = u32::from(match bytes.get(offset + 1).copied()? {
            0 => 256,
            height => u16::from(height),
        });
        if width == 0 || height == 0 {
            continue;
        }
        let bits_per_pixel = read_u16(bytes, offset + 10, true)?;
        let score = (bits_per_pixel, width.saturating_mul(height));
        if best.is_none_or(|(best_score, _)| score > best_score) {
            best = Some((score, (width, height)));
        }
    }
    best.map(|(_, dimensions)| dimensions)
}

fn parse_tiff_dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    let little_endian = match bytes.get(0..2)? {
        b"II" => true,
        b"MM" => false,
        _ => return None,
    };
    if read_u16(bytes, 2, little_endian)? != 42 {
        return None;
    }
    let ifd_offset = usize::try_from(read_u32(bytes, 4, little_endian)?).ok()?;
    let entry_count = usize::from(read_u16(bytes, ifd_offset, little_endian)?);
    let entries_start = ifd_offset.checked_add(2)?;
    let entries_end = entries_start.checked_add(entry_count.checked_mul(12)?)?;
    if entries_end > bytes.len() {
        return None;
    }

    let mut width = None;
    let mut height = None;
    for index in 0..entry_count {
        let entry = entries_start + index * 12;
        let tag = read_u16(bytes, entry, little_endian)?;
        if tag != 256 && tag != 257 {
            continue;
        }
        let field_type = read_u16(bytes, entry + 2, little_endian)?;
        if read_u32(bytes, entry + 4, little_endian)? != 1 {
            continue;
        }
        if field_type != 3 && field_type != 4 {
            continue;
        }
        let value_offset = entry + 8;
        let value = if field_type == 3 {
            u32::from(read_u16(bytes, value_offset, little_endian)?)
        } else {
            read_u32(bytes, value_offset, little_endian)?
        };
        if tag == 256 {
            width = Some(value);
        } else {
            height = Some(value);
        }
    }
    let dimensions = (width?, height?);
    (dimensions.0 > 0 && dimensions.1 > 0).then_some(dimensions)
}

/// Parses natural pixel dimensions `(width, height)` from every GPUI-supported raster format.
pub fn parse_image_dimensions(format: ImageFormat, bytes: &[u8]) -> Option<(u32, u32)> {
    match format {
        ImageFormat::Png => {
            if bytes.len() < 24 || &bytes[0..8] != b"\x89PNG\r\n\x1a\n" || &bytes[12..16] != b"IHDR"
            {
                return None;
            }
            let w = u32::from_be_bytes([bytes[16], bytes[17], bytes[18], bytes[19]]);
            let h = u32::from_be_bytes([bytes[20], bytes[21], bytes[22], bytes[23]]);
            (w > 0 && h > 0).then_some((w, h))
        }
        ImageFormat::Gif => {
            if bytes.len() < 10 || (&bytes[0..6] != b"GIF87a" && &bytes[0..6] != b"GIF89a") {
                return None;
            }
            let w = u32::from(u16::from_le_bytes([bytes[6], bytes[7]]));
            let h = u32::from(u16::from_le_bytes([bytes[8], bytes[9]]));
            (w > 0 && h > 0).then_some((w, h))
        }
        ImageFormat::Webp => {
            if bytes.len() < 16 || &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WEBP" {
                return None;
            }
            match &bytes[12..16] {
                b"VP8X" => {
                    if bytes.len() < 30 {
                        return None;
                    }
                    let w = 1 + u32::from_le_bytes([bytes[24], bytes[25], bytes[26], 0]);
                    let h = 1 + u32::from_le_bytes([bytes[27], bytes[28], bytes[29], 0]);
                    (w > 0 && h > 0).then_some((w, h))
                }
                b"VP8 " => {
                    if bytes.len() < 30 || &bytes[23..26] != b"\x9d\x01\x2a" {
                        return None;
                    }
                    let w = u32::from(u16::from_le_bytes([bytes[26], bytes[27]]) & 0x3FFF);
                    let h = u32::from(u16::from_le_bytes([bytes[28], bytes[29]]) & 0x3FFF);
                    (w > 0 && h > 0).then_some((w, h))
                }
                b"VP8L" => {
                    if bytes.len() < 25 || bytes[20] != 0x2F {
                        return None;
                    }
                    let bits = u32::from_le_bytes([bytes[21], bytes[22], bytes[23], bytes[24]]);
                    let w = (bits & 0x3FFF) + 1;
                    let h = ((bits >> 14) & 0x3FFF) + 1;
                    (w > 0 && h > 0).then_some((w, h))
                }
                _ => None,
            }
        }
        ImageFormat::Jpeg => {
            if bytes.len() < 4 || bytes[0] != 0xFF || bytes[1] != 0xD8 {
                return None;
            }
            let mut i = 2usize;
            while i + 3 < bytes.len() {
                if bytes[i] != 0xFF {
                    i += 1;
                    continue;
                }
                while i < bytes.len() && bytes[i] == 0xFF {
                    i += 1;
                }
                if i >= bytes.len() {
                    break;
                }
                let marker = bytes[i];
                i += 1;
                if marker == 0xD9 || marker == 0xDA {
                    break;
                }
                if marker == 0x00 || (0xD0..=0xD8).contains(&marker) {
                    continue;
                }
                if i + 1 >= bytes.len() {
                    break;
                }
                let seg_len = usize::from(u16::from_be_bytes([bytes[i], bytes[i + 1]]));
                if seg_len < 2 || i + seg_len > bytes.len() {
                    break;
                }
                let is_start_of_frame =
                    matches!(marker, 0xC0..=0xC3 | 0xC5..=0xC7 | 0xC9..=0xCB | 0xCD..=0xCF);
                if is_start_of_frame && seg_len >= 7 {
                    let h = u32::from(u16::from_be_bytes([bytes[i + 3], bytes[i + 4]]));
                    let w = u32::from(u16::from_be_bytes([bytes[i + 5], bytes[i + 6]]));
                    return (w > 0 && h > 0).then_some((w, h));
                }
                i += seg_len;
            }
            None
        }
        ImageFormat::Bmp => parse_bmp_dimensions(bytes),
        ImageFormat::Ico => parse_ico_dimensions(bytes),
        ImageFormat::Tiff => parse_tiff_dimensions(bytes),
        _ => None,
    }
}

/// Decodes a `data:image/<fmt>;base64,<payload>` URL into a GPUI [`Image`].
pub fn decode_data_url_image(data_url: &str) -> Option<Arc<Image>> {
    decode_data_url_image_with_meta(data_url).map(|(img, _, _)| img)
}

type DecodedImageMeta = (Arc<Image>, usize, Option<(u32, u32)>);

pub type DecodedRasterImage = (Arc<Image>, Option<(u32, u32)>);

/// Validates raster bytes off the UI thread, then preserves the original encoded bytes for GPUI.
/// Keeping the encoded source intact lets GPUI retain animated GIF and WebP playback.
pub fn decode_raster_image(
    format: ImageFormat,
    bytes: Vec<u8>,
) -> Result<DecodedRasterImage, String> {
    let codec_format = match format {
        ImageFormat::Png => ::image::ImageFormat::Png,
        ImageFormat::Jpeg => ::image::ImageFormat::Jpeg,
        ImageFormat::Gif => ::image::ImageFormat::Gif,
        ImageFormat::Webp => ::image::ImageFormat::WebP,
        ImageFormat::Bmp => ::image::ImageFormat::Bmp,
        ImageFormat::Ico => ::image::ImageFormat::Ico,
        ImageFormat::Tiff => ::image::ImageFormat::Tiff,
        _ => return Err("This image format is not a supported raster preview.".to_string()),
    };
    ::image::ImageReader::with_format(std::io::Cursor::new(&bytes), codec_format)
        .decode()
        .map_err(|error| error.to_string())?;
    let natural_size = parse_image_dimensions(format, &bytes);
    Ok((Arc::new(Image::from_bytes(format, bytes)), natural_size))
}

fn decode_data_url_image_with_meta(data_url: &str) -> Option<DecodedImageMeta> {
    let rest = data_url.strip_prefix("data:")?;
    let (meta, b64) = rest.split_once(";base64,")?;
    let format = match meta {
        "image/png" => ImageFormat::Png,
        "image/jpeg" | "image/jpg" => ImageFormat::Jpeg,
        "image/gif" => ImageFormat::Gif,
        "image/webp" => ImageFormat::Webp,
        _ => return None,
    };
    let bytes = base64::engine::general_purpose::STANDARD.decode(b64).ok()?;
    let len = bytes.len();
    let natural_size = parse_image_dimensions(format, &bytes);
    Some((
        Arc::new(Image::from_bytes(format, bytes)),
        len,
        natural_size,
    ))
}

/// Retained Lightbox chrome around the shared native image inspection surface.
struct ImageLightboxView {
    inspection: Entity<ImageInspectionState>,
    title: SharedString,
    url: String,
    opens_in_browser: bool,
    dialog_id: Rc<Cell<Option<DialogId>>>,
}

impl Render for ImageLightboxView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let palette = OxideTheme::read(cx).palette;
        let viewport = window.viewport_size();
        // Viewport-derived dialog geometry is physical; fixed chrome remains on the rem scale.
        let canvas_h = (f32::from(viewport.height) * 0.72).max(280.0);
        let inspection_chrome = f32::from(rems(3.75).to_pixels(window.rem_size()));
        let natural_size = self.inspection.read(cx).natural_size();
        let url = self.url.clone();
        let opens_in_browser = self.opens_in_browser;
        let dialog_id = Rc::clone(&self.dialog_id);

        v_flex()
            .id("github-image-lightbox")
            .test_support()
            .w_full()
            .overflow_hidden()
            .rounded(theme.radius_lg)
            .child(
                h_flex()
                    .w_full()
                    .h_11()
                    .flex_shrink_0()
                    .px_3()
                    .gap_2()
                    .justify_between()
                    .items_center()
                    .bg(palette.surface)
                    .border_b_1()
                    .border_color(palette.border)
                    .child(
                        h_flex()
                            .flex_1()
                            .min_w_0()
                            .gap_2()
                            .items_center()
                            .child(
                                Icon::new(LucideIcon::Eye)
                                    .small()
                                    .text_color(palette.text_muted),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_sm()
                                    .font_semibold()
                                    .text_color(palette.text_bright)
                                    .child(self.title.clone()),
                            )
                            .when_some(natural_size, |row, (width, height)| {
                                row.child(
                                    div()
                                        .px_1p5()
                                        .py_0p5()
                                        .rounded(theme.radius)
                                        .bg(palette.background)
                                        .border_1()
                                        .border_color(palette.border)
                                        .text_xs()
                                        .text_color(palette.text_muted)
                                        .child(format!("{width} × {height}")),
                                )
                            }),
                    )
                    .child(
                        h_flex()
                            .gap_1p5()
                            .items_center()
                            .flex_shrink_0()
                            .when(opens_in_browser, |row| {
                                let url = url.clone();
                                row.child(
                                    Button::new("lightbox-open-browser")
                                        .xsmall()
                                        .ghost()
                                        .icon(IconName::ExternalLink)
                                        .label("Open in browser")
                                        .on_click(move |_, window, cx| {
                                            open_external_link(&url, window, cx);
                                        }),
                                )
                            })
                            .child(
                                // One physical pixel is intentional for the toolbar hairline.
                                div().w(px(1.0)).h_4().bg(palette.border),
                            )
                            .child(
                                Button::new("lightbox-close")
                                    .xsmall()
                                    .ghost()
                                    .icon(IconName::Close)
                                    .tooltip("Close (Esc)")
                                    .on_click(move |_, window, cx| {
                                        if let Some(id) = dialog_id.get() {
                                            window.close_dialog_by_id(id, cx);
                                        } else {
                                            window.close_dialog(cx);
                                        }
                                    }),
                            ),
                    ),
            )
            .child(
                div()
                    .w_full()
                    .h(px(canvas_h + inspection_chrome))
                    .child(self.inspection.clone()),
            )
    }
}

enum LightboxImage {
    Image(Arc<Image>),
    Rendered(Arc<RenderImage>),
}

/// Opens a large centered Image Lightbox dialog for an issue/PR/comment image.
pub fn open_image_lightbox(
    image: Arc<Image>,
    natural_size: Option<(u32, u32)>,
    alt: String,
    url: String,
    window: &mut Window,
    cx: &mut App,
) {
    open_image_lightbox_inner(
        LightboxImage::Image(image),
        natural_size,
        alt,
        url,
        true,
        window,
        cx,
    );
}

/// Opens the same Image Lightbox for a local file, without a browser action.
pub fn open_local_image_lightbox(
    image: Arc<Image>,
    natural_size: Option<(u32, u32)>,
    alt: String,
    path: String,
    window: &mut Window,
    cx: &mut App,
) {
    open_image_lightbox_inner(
        LightboxImage::Image(image),
        natural_size,
        alt,
        path,
        false,
        window,
        cx,
    );
}

/// Opens the Image Lightbox for an SVG already rasterized off the UI thread.
pub fn open_local_rendered_image_lightbox(
    image: Arc<RenderImage>,
    natural_size: Option<(u32, u32)>,
    alt: String,
    path: String,
    window: &mut Window,
    cx: &mut App,
) {
    open_image_lightbox_inner(
        LightboxImage::Rendered(image),
        natural_size,
        alt,
        path,
        false,
        window,
        cx,
    );
}

fn open_image_lightbox_inner(
    image: LightboxImage,
    natural_size: Option<(u32, u32)>,
    alt: String,
    url: String,
    opens_in_browser: bool,
    window: &mut Window,
    cx: &mut App,
) {
    let vp = window.viewport_size();
    // Physical exception: the dialog is clamped against the measured native window, not rem zoom.
    let dialog_w = (f32::from(vp.width) * 0.88).clamp(480.0, 1200.0);
    let title: SharedString = if alt.trim().is_empty() {
        "Image preview".into()
    } else {
        alt.into()
    };
    let dialog_id = Rc::new(Cell::new(None));
    let inspection = cx.new(|cx| match image {
        LightboxImage::Image(image) => {
            ImageInspectionState::new("lightbox", image, natural_size, cx).with_footer(true)
        }
        LightboxImage::Rendered(image) => {
            ImageInspectionState::new_rendered("lightbox", image, natural_size, cx)
                .with_footer(true)
        }
    });
    inspection.update(cx, |state, _| state.focus_on_next_render());
    let view = cx.new(|_| ImageLightboxView {
        inspection,
        title,
        url,
        opens_in_browser,
        dialog_id: Rc::clone(&dialog_id),
    });

    let view_for_dialog = view;
    let opened_id = window.open_dialog(cx, move |dialog, _, _| {
        let view_for_content = view_for_dialog.clone();
        dialog
            .p_0()
            .gap_0()
            .min_h_0()
            .w(px(dialog_w))
            .centered()
            .overlay(true)
            .overlay_closable(true)
            .keyboard(true)
            .close_button(false)
            .entrance(DialogEntrance::Fade)
            .on_ok(|_, _, _| false)
            .content(move |content, _, _| content.p_0().gap_0().child(view_for_content.clone()))
    });
    dialog_id.set(Some(opened_id));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identifies_github_image_urls() {
        assert!(is_github_image_url(
            "https://github.com/user-attachments/assets/84ccda0a-5c4a-4fe4-b897-ed3f90e852b2"
        ));
        assert!(is_github_image_url(
            "https://private-user-images.githubusercontent.com/1/2-x.png?jwt=abc"
        ));
        assert!(is_github_image_url(
            "https://avatars.githubusercontent.com/u/1?v=4"
        ));
        assert!(!is_github_image_url("https://example.com/pic.png"));
        assert!(!is_github_image_url(
            "http://github.com/user-attachments/assets/abc"
        ));
    }

    #[test]
    fn extracts_asset_uuid_and_resolves_signed_url() {
        let url = "https://github.com/user-attachments/assets/84CCDA0A-5C4A-4FE4-B897-ED3F90E852B2";
        assert_eq!(
            github_asset_id(url).as_deref(),
            Some("84ccda0a-5c4a-4fe4-b897-ed3f90e852b2")
        );
        let signed = vec![SignedImage {
            asset_id: "84ccda0a-5c4a-4fe4-b897-ed3f90e852b2".to_string(),
            signed_url: "https://private-user-images.githubusercontent.com/1/signed.png"
                .to_string(),
        }];
        assert_eq!(
            resolve_signed_url(url, &signed),
            "https://private-user-images.githubusercontent.com/1/signed.png"
        );
    }

    #[test]
    fn builds_avatar_cache_keys_and_decodes_png_data_url() {
        assert_eq!(
            avatar_cache_key("app/dependabot", 20),
            Some(("avatar:bot:dependabot:20".into(), "D".into()))
        );
        assert_eq!(
            avatar_cache_key("dependabot[bot]", 20),
            Some(("avatar:bot:dependabot:20".into(), "D".into()))
        );
        assert_eq!(
            avatar_cache_key("dependabot", 20),
            Some(("avatar:user:dependabot:20".into(), "D".into()))
        );
        assert!(avatar_cache_key("bad/login", 20).is_none());
        let decoded = decode_data_url_image("data:image/gif;base64,R0lGODlh");
        assert!(decoded.is_some());
    }

    #[test]
    fn parses_natural_dimensions_for_png_gif_jpeg_and_webp() {
        let mut png = Vec::from(&b"\x89PNG\r\n\x1a\n\x00\x00\x00\rIHDR"[..]);
        png.extend_from_slice(&1920u32.to_be_bytes());
        png.extend_from_slice(&1080u32.to_be_bytes());
        assert_eq!(
            parse_image_dimensions(ImageFormat::Png, &png),
            Some((1920, 1080))
        );

        let mut gif = Vec::from(&b"GIF89a"[..]);
        gif.extend_from_slice(&320u16.to_le_bytes());
        gif.extend_from_slice(&240u16.to_le_bytes());
        assert_eq!(
            parse_image_dimensions(ImageFormat::Gif, &gif),
            Some((320, 240))
        );

        let jpeg = [
            0xFF, 0xD8, 0xFF, 0xE0, 0x00, 0x04, 0x00, 0x00, 0xFF, 0xC0, 0x00, 0x0B, 0x08, 0x01,
            0xE0, 0x02, 0x80, 0x03, 0x01, 0x11, 0x00,
        ];
        assert_eq!(
            parse_image_dimensions(ImageFormat::Jpeg, &jpeg),
            Some((640, 480))
        );

        let mut webp =
            Vec::from(&b"RIFF\x00\x00\x00\x00WEBPVP8X\x00\x00\x00\x00\x00\x00\x00\x00"[..]);
        webp.extend_from_slice(&[0x1F, 0x03, 0x00]); // 800 - 1 = 799 (0x031F)
        webp.extend_from_slice(&[0x57, 0x02, 0x00]); // 600 - 1 = 599 (0x0257)
        assert_eq!(
            parse_image_dimensions(ImageFormat::Webp, &webp),
            Some((800, 600))
        );
    }

    #[test]
    fn parses_lossy_and_lossless_webp_dimensions() {
        let mut lossy = Vec::from(&b"RIFF\0\0\0\0WEBPVP8 \0\0\0\0\0\0\0\x9d\x01\x2a"[..]);
        lossy.extend_from_slice(&2u16.to_le_bytes());
        lossy.extend_from_slice(&3u16.to_le_bytes());
        assert_eq!(
            parse_image_dimensions(ImageFormat::Webp, &lossy),
            Some((2, 3))
        );

        let mut lossless = Vec::from(&b"RIFF\0\0\0\0WEBPVP8L\0\0\0\0\x2f"[..]);
        let dimensions = 1u32 | (2u32 << 14);
        lossless.extend_from_slice(&dimensions.to_le_bytes());
        assert_eq!(lossless.len(), 25);
        assert_eq!(
            parse_image_dimensions(ImageFormat::Webp, &lossless),
            Some((2, 3))
        );
    }

    #[test]
    fn parses_natural_dimensions_for_bmp_ico_and_tiff() {
        let mut bmp = Vec::from(&b"BM"[..]);
        bmp.extend_from_slice(&[0; 12]);
        bmp.extend_from_slice(&40u32.to_le_bytes());
        bmp.extend_from_slice(&640i32.to_le_bytes());
        bmp.extend_from_slice(&(-480i32).to_le_bytes());
        assert_eq!(
            parse_image_dimensions(ImageFormat::Bmp, &bmp),
            Some((640, 480))
        );

        let mut ico = Vec::from(&[0, 0, 1, 0, 2, 0]);
        for (width, height, bits) in [(16u8, 16u8, 8u16), (0, 0, 32)] {
            ico.extend_from_slice(&[width, height, 0, 0]);
            ico.extend_from_slice(&1u16.to_le_bytes());
            ico.extend_from_slice(&bits.to_le_bytes());
            ico.extend_from_slice(&[0; 8]);
        }
        assert_eq!(
            parse_image_dimensions(ImageFormat::Ico, &ico),
            Some((256, 256))
        );

        let mut tiff = Vec::from(&b"II"[..]);
        tiff.extend_from_slice(&42u16.to_le_bytes());
        tiff.extend_from_slice(&8u32.to_le_bytes());
        tiff.extend_from_slice(&2u16.to_le_bytes());
        tiff.extend_from_slice(&256u16.to_le_bytes());
        tiff.extend_from_slice(&4u16.to_le_bytes());
        tiff.extend_from_slice(&1u32.to_le_bytes());
        tiff.extend_from_slice(&640u32.to_le_bytes());
        tiff.extend_from_slice(&257u16.to_le_bytes());
        tiff.extend_from_slice(&3u16.to_le_bytes());
        tiff.extend_from_slice(&1u32.to_le_bytes());
        tiff.extend_from_slice(&480u16.to_le_bytes());
        tiff.extend_from_slice(&[0; 6]);
        assert_eq!(
            parse_image_dimensions(ImageFormat::Tiff, &tiff),
            Some((640, 480))
        );
    }

    #[test]
    fn failed_entries_are_bounded_by_max_failed_entries() {
        let mut cache = GithubImageCache::new();
        for idx in 0..2000 {
            cache.insert_failed(format!("https://avatars.githubusercontent.com/u/{idx}"));
        }
        assert!(cache.failed_order.len() <= MAX_FAILED_ENTRIES);
        assert!(cache.entries.len() <= MAX_FAILED_ENTRIES);
        assert!(
            !cache
                .entries
                .contains_key("https://avatars.githubusercontent.com/u/0")
        );
        assert!(
            cache
                .entries
                .contains_key("https://avatars.githubusercontent.com/u/1999")
        );
    }
}
