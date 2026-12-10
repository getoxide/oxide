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
    ActiveTheme as _, Icon, IconName, Selectable as _, Sizable as _, StyledExt as _,
    WindowExt as _, h_flex, v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    App, AppContext as _, Bounds, Context, Entity, FocusHandle, Global, Image, ImageFormat,
    ImageSource, InteractiveElement as _, IntoElement, KeyDownEvent, MouseButton, MouseDownEvent,
    MouseMoveEvent, ObjectFit, ParentElement as _, Pixels, Point, Render, ScrollEvent,
    SharedString, Styled as _, StyledImage as _, Task, Window, canvas, div, img, point, px,
};
use oxide_core::SignedImage;

use crate::assets::LucideIcon;
use crate::bridge::CoreGlobal;
use crate::theme::OxideTheme;
use crate::theme::scale::ButtonRole;
use crate::workspace::model::WorkspaceModel;

/// Maximum concurrent `fetch_github_image` calls (each holds a blocking thread & HTTP request).
pub const MAX_IMAGE_FETCHES: usize = 4;
const MAX_CACHE_BYTES: usize = 48 * 1024 * 1024;
pub const MAX_FAILED_ENTRIES: usize = 512;
const NOTIFY_COALESCE_WINDOW: Duration = Duration::from_millis(40);
const MIN_ZOOM: f32 = 0.1;
const MAX_ZOOM: f32 = 8.0;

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
    project_id: u32,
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
        if matches!(self.entries.get(&cache_key), Some(ImageEntry::Failed)) {
            self.entries.remove(&cache_key);
            if let Some(pos) = self.failed_order.iter().position(|k| k == &cache_key) {
                self.failed_order.remove(pos);
            }
        }
        self.request(project_id, cache_key, fetch_url, cx);
    }

    pub fn request(
        &mut self,
        project_id: u32,
        cache_key: String,
        fetch_url: String,
        cx: &mut Context<Self>,
    ) {
        self.enqueue(project_id, cache_key, FetchSource::ImageUrl(fetch_url), cx);
    }

    pub fn request_avatar(
        &mut self,
        project_id: u32,
        cache_key: String,
        login: String,
        size_px: u32,
        cx: &mut Context<Self>,
    ) {
        self.enqueue(
            project_id,
            cache_key,
            FetchSource::Avatar { login, size_px },
            cx,
        );
    }

    fn enqueue(
        &mut self,
        project_id: u32,
        cache_key: String,
        source: FetchSource,
        cx: &mut Context<Self>,
    ) {
        if self.entries.contains_key(&cache_key) {
            return;
        }
        self.entries.insert(cache_key.clone(), ImageEntry::Loading);
        self.queue.push_back(PendingFetch {
            project_id,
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
                let pid = req.project_id;
                let decoded = cx
                    .background_executor()
                    .spawn(async move {
                        let data_url = match &source {
                            FetchSource::ImageUrl(fetch_url) => {
                                core.fetch_github_image(pid, fetch_url).ok()?
                            }
                            FetchSource::Avatar { login, size_px } => {
                                core.fetch_github_avatar(pid, login, *size_px).ok()?
                            }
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
    if let Some(cache) = GithubImageCache::try_entity(cx) {
        cache.update(cx, |c, cx| c.request(project_id, cache_key, fetch_url, cx));
    }
}

/// Retries a failed image load in the global [`GithubImageCache`].
pub fn retry_cached_image(project_id: u32, cache_key: String, fetch_url: String, cx: &mut App) {
    if let Some(cache) = GithubImageCache::try_entity(cx) {
        cache.update(cx, |c, cx| c.retry(project_id, cache_key, fetch_url, cx));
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
    if let Some(cache) = GithubImageCache::try_entity(cx) {
        cache.update(cx, |this, cx| {
            this.request_avatar(project_id, cache_key, login, size_px, cx);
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

/// Parses natural pixel dimensions `(width, height)` from PNG, GIF, JPEG, or WebP headers.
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
            if bytes.len() < 30 || &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WEBP" {
                return None;
            }
            match &bytes[12..16] {
                b"VP8X" => {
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
                if matches!(marker, 0xC0..=0xC2) && seg_len >= 7 {
                    let h = u32::from(u16::from_be_bytes([bytes[i + 3], bytes[i + 4]]));
                    let w = u32::from(u16::from_be_bytes([bytes[i + 5], bytes[i + 6]]));
                    return (w > 0 && h > 0).then_some((w, h));
                }
                i += seg_len;
            }
            None
        }
        _ => None,
    }
}

/// Decodes a `data:image/<fmt>;base64,<payload>` URL into a GPUI [`Image`].
pub fn decode_data_url_image(data_url: &str) -> Option<Arc<Image>> {
    decode_data_url_image_with_meta(data_url).map(|(img, _, _)| img)
}

type DecodedImageMeta = (Arc<Image>, usize, Option<(u32, u32)>);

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

#[derive(Clone, Copy, PartialEq)]
enum ZoomMode {
    Fit,
    Custom(f32),
}

#[derive(Clone, Copy)]
struct PanDrag {
    button: MouseButton,
    start_pos: Point<Pixels>,
    start_pan: Point<Pixels>,
}

/// Computes the new pan offset when zooming from `old_scale` to `new_scale` around `cursor_rel`
/// (cursor position relative to canvas center), keeping the pixel under the cursor stationary.
pub fn zoom_around_cursor(
    old_scale: f32,
    new_scale: f32,
    old_pan: Point<Pixels>,
    cursor_rel: Point<Pixels>,
) -> Point<Pixels> {
    if old_scale <= f32::EPSILON {
        return old_pan;
    }
    let ratio = new_scale / old_scale;
    let cx = f32::from(cursor_rel.x);
    let cy = f32::from(cursor_rel.y);
    let px_x = f32::from(old_pan.x);
    let px_y = f32::from(old_pan.y);
    point(px(cx - (cx - px_x) * ratio), px(cy - (cy - px_y) * ratio))
}

/// Retained view for the full-size Image Lightbox dialog with scroll-wheel zoom and middle-mouse pan.
struct ImageLightboxView {
    image: Arc<Image>,
    natural_size: Option<(u32, u32)>,
    title: SharedString,
    url: String,
    workspace_model: Entity<WorkspaceModel>,
    zoom_mode: ZoomMode,
    pan: Point<Pixels>,
    panning: Option<PanDrag>,
    canvas_bounds: Rc<Cell<Bounds<Pixels>>>,
    focus_handle: FocusHandle,
    needs_initial_focus: Cell<bool>,
    dialog_id: Rc<Cell<Option<DialogId>>>,
}

impl ImageLightboxView {
    fn compute_fit_scale(&self, canvas_w: f32, canvas_h: f32) -> f32 {
        let usable_w = (canvas_w - 24.0).max(120.0);
        let usable_h = (canvas_h - 24.0).max(120.0);
        match self.natural_size {
            Some((nw, nh)) if nw > 0 && nh > 0 => {
                (usable_w / nw as f32).min(usable_h / nh as f32).min(1.0)
            }
            _ => 1.0,
        }
    }

    fn effective_scale(&self, canvas_w: f32, canvas_h: f32) -> f32 {
        match self.zoom_mode {
            ZoomMode::Fit => self.compute_fit_scale(canvas_w, canvas_h),
            ZoomMode::Custom(z) => z,
        }
    }

    fn reset_to_fit(&mut self, cx: &mut Context<Self>) {
        self.zoom_mode = ZoomMode::Fit;
        self.pan = point(px(0.0), px(0.0));
        self.panning = None;
        cx.notify();
    }

    fn set_custom_zoom(&mut self, next: f32, cx: &mut Context<Self>) {
        self.zoom_mode = ZoomMode::Custom(next.clamp(MIN_ZOOM, MAX_ZOOM));
        cx.notify();
    }

    fn step_zoom(&mut self, factor: f32, cx: &mut Context<Self>) {
        let bounds = self.canvas_bounds.get();
        let old_scale = self.effective_scale(
            f32::from(bounds.size.width).max(320.0),
            f32::from(bounds.size.height).max(240.0),
        );
        let new_scale = (old_scale * factor).clamp(MIN_ZOOM, MAX_ZOOM);
        self.pan = zoom_around_cursor(old_scale, new_scale, self.pan, point(px(0.0), px(0.0)));
        self.zoom_mode = ZoomMode::Custom(new_scale);
        cx.notify();
    }
}

impl Render for ImageLightboxView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.needs_initial_focus.replace(false) {
            self.focus_handle.focus(window, cx);
        }

        let theme = cx.theme();
        let palette = OxideTheme::read(cx).palette;
        let vp = window.viewport_size();
        let canvas_h = (f32::from(vp.height) * 0.72).max(280.0);
        let fallback_w = (f32::from(vp.width) * 0.88).clamp(480.0, 1200.0);

        let stored_bounds = self.canvas_bounds.get();
        let canvas_w = if f32::from(stored_bounds.size.width) > 1.0 {
            f32::from(stored_bounds.size.width)
        } else {
            fallback_w
        };
        let actual_canvas_h = if f32::from(stored_bounds.size.height) > 1.0 {
            f32::from(stored_bounds.size.height)
        } else {
            canvas_h
        };

        let fit_scale = self.compute_fit_scale(canvas_w, actual_canvas_h);
        let effective_scale = self.effective_scale(canvas_w, actual_canvas_h);
        let is_fit = matches!(self.zoom_mode, ZoomMode::Fit);
        let is_100 = matches!(self.zoom_mode, ZoomMode::Custom(z) if (z - 1.0).abs() < 0.01);
        let is_zoomed_beyond_fit = effective_scale > fit_scale + 0.01;
        let zoom_pct = (effective_scale * 100.0).round() as u32;
        let zoom_readout = if is_fit {
            format!("Fit ({zoom_pct}%)")
        } else {
            format!("{zoom_pct}%")
        };

        let (base_w, base_h) = match self.natural_size {
            Some((nw, nh)) if nw > 0 && nh > 0 => (nw as f32, nh as f32),
            _ => (
                (canvas_w - 24.0).max(120.0),
                (actual_canvas_h - 24.0).max(120.0),
            ),
        };
        let display_w = (base_w * effective_scale).max(16.0);
        let display_h = (base_h * effective_scale).max(16.0);
        let img_left = canvas_w * 0.5 + f32::from(self.pan.x) - display_w * 0.5;
        let img_top = actual_canvas_h * 0.5 + f32::from(self.pan.y) - display_h * 0.5;

        let url = self.url.clone();
        let wm = self.workspace_model.clone();
        let bounds_cell = Rc::clone(&self.canvas_bounds);
        let dialog_id = Rc::clone(&self.dialog_id);

        v_flex()
            .id("github-image-lightbox")
            .track_focus(&self.focus_handle)
            .w_full()
            .overflow_hidden()
            .rounded(theme.radius_lg)
            .on_key_down(cx.listener(|this, ev: &KeyDownEvent, _, cx| {
                match ev.keystroke.key.as_str() {
                    "+" | "=" => {
                        this.step_zoom(1.25, cx);
                        cx.stop_propagation();
                    }
                    "-" => {
                        this.step_zoom(0.8, cx);
                        cx.stop_propagation();
                    }
                    "0" => {
                        this.reset_to_fit(cx);
                        cx.stop_propagation();
                    }
                    "1" => {
                        this.pan = point(px(0.0), px(0.0));
                        this.set_custom_zoom(1.0, cx);
                        cx.stop_propagation();
                    }
                    _ => {}
                }
            }))
            .child(
                h_flex()
                    .w_full()
                    .h(px(44.0))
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
                            .when_some(self.natural_size, |row, (nw, nh)| {
                                row.child(
                                    div()
                                        .px_2()
                                        .py_0p5()
                                        .rounded(theme.radius)
                                        .bg(palette.background)
                                        .border_1()
                                        .border_color(palette.border)
                                        .text_xs()
                                        .text_color(palette.text_muted)
                                        .child(format!("{nw} × {nh}")),
                                )
                            }),
                    )
                    .child(
                        h_flex()
                            .gap_1()
                            .items_center()
                            .flex_shrink_0()
                            .child(
                                h_flex()
                                    .items_center()
                                    .px_0p5()
                                    .py_0p5()
                                    .rounded(theme.radius)
                                    .bg(palette.background)
                                    .border_1()
                                    .border_color(palette.border)
                                    .child(
                                        Button::new("lightbox-zoom-out")
                                            .with_size(ButtonRole::Toolbar.size())
                                            .ghost()
                                            .icon(IconName::Minus)
                                            .tooltip("Zoom out (-)")
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.step_zoom(0.8, cx);
                                            })),
                                    )
                                    .child(
                                        Button::new("lightbox-zoom-readout")
                                            .with_size(ButtonRole::Toolbar.size())
                                            .ghost()
                                            .label(format!("{zoom_pct}%"))
                                            .tooltip("Reset to fit (0)")
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.reset_to_fit(cx);
                                            })),
                                    )
                                    .child(
                                        Button::new("lightbox-zoom-in")
                                            .with_size(ButtonRole::Toolbar.size())
                                            .ghost()
                                            .icon(IconName::Plus)
                                            .tooltip("Zoom in (+)")
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.step_zoom(1.25, cx);
                                            })),
                                    ),
                            )
                            .child(
                                Button::new("lightbox-fit")
                                    .with_size(ButtonRole::Toolbar.size())
                                    .outline()
                                    .selected(is_fit)
                                    .label("Fit")
                                    .tooltip("Fit image to viewport (0)")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.reset_to_fit(cx);
                                    })),
                            )
                            .child(
                                Button::new("lightbox-zoom-100")
                                    .with_size(ButtonRole::Toolbar.size())
                                    .outline()
                                    .selected(is_100)
                                    .label("100%")
                                    .tooltip("Actual size (1)")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.pan = point(px(0.0), px(0.0));
                                        this.set_custom_zoom(1.0, cx);
                                    })),
                            ),
                    )
                    .child(
                        h_flex()
                            .gap_2()
                            .items_center()
                            .flex_shrink_0()
                            .child(
                                Button::new("lightbox-open-browser")
                                    .with_size(ButtonRole::Toolbar.size())
                                    .ghost()
                                    .icon(IconName::ExternalLink)
                                    .label("Open in browser")
                                    .on_click(move |_, window, cx| {
                                        wm.update(cx, |m, cx| {
                                            m.open_external_link(&url, window, cx)
                                        });
                                    }),
                            )
                            .child(div().w(px(1.0)).h(px(16.0)).bg(palette.border))
                            .child(
                                Button::new("lightbox-close")
                                    .with_size(ButtonRole::Toolbar.size())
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
                    .id("lightbox-image-viewport")
                    .relative()
                    .w_full()
                    .h(px(canvas_h))
                    .overflow_hidden()
                    .bg(palette.background)
                    .when(self.panning.is_some(), |el| el.cursor_grabbing())
                    .when(self.panning.is_none() && is_zoomed_beyond_fit, |el| {
                        el.cursor_grab()
                    })
                    .on_scroll(cx.listener(|this, ev: &ScrollEvent, _, cx| {
                        let dy = f32::from(ev.delta.pixel_delta(px(32.0)).y);
                        if dy.abs() <= f32::EPSILON {
                            return;
                        }
                        let bounds = this.canvas_bounds.get();
                        let cw = f32::from(bounds.size.width).max(320.0);
                        let ch = f32::from(bounds.size.height).max(240.0);
                        let old_scale = this.effective_scale(cw, ch);
                        let new_scale = (old_scale * (dy * 0.0025).exp()).clamp(MIN_ZOOM, MAX_ZOOM);
                        let center = bounds.center();
                        let cursor_rel = point(ev.position.x - center.x, ev.position.y - center.y);
                        this.pan = zoom_around_cursor(old_scale, new_scale, this.pan, cursor_rel);
                        this.zoom_mode = ZoomMode::Custom(new_scale);
                        cx.stop_propagation();
                        cx.notify();
                    }))
                    .on_mouse_down(
                        MouseButton::Middle,
                        cx.listener(|this, ev: &MouseDownEvent, _, cx| {
                            this.panning = Some(PanDrag {
                                button: MouseButton::Middle,
                                start_pos: ev.position,
                                start_pan: this.pan,
                            });
                            cx.stop_propagation();
                            cx.notify();
                        }),
                    )
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, ev: &MouseDownEvent, _, cx| {
                            if ev.click_count >= 2 {
                                let bounds = this.canvas_bounds.get();
                                let cw = f32::from(bounds.size.width).max(320.0);
                                let ch = f32::from(bounds.size.height).max(240.0);
                                let fit = this.compute_fit_scale(cw, ch);
                                if matches!(this.zoom_mode, ZoomMode::Fit) {
                                    let target = if fit >= 0.99 { 2.0 } else { 1.0 };
                                    this.pan = point(px(0.0), px(0.0));
                                    this.set_custom_zoom(target, cx);
                                } else {
                                    this.reset_to_fit(cx);
                                }
                                cx.stop_propagation();
                                return;
                            }
                            let bounds = this.canvas_bounds.get();
                            let cw = f32::from(bounds.size.width).max(320.0);
                            let ch = f32::from(bounds.size.height).max(240.0);
                            let fit = this.compute_fit_scale(cw, ch);
                            if this.effective_scale(cw, ch) > fit + 0.01 {
                                this.panning = Some(PanDrag {
                                    button: MouseButton::Left,
                                    start_pos: ev.position,
                                    start_pan: this.pan,
                                });
                                cx.stop_propagation();
                                cx.notify();
                            }
                        }),
                    )
                    .on_mouse_move(cx.listener(|this, ev: &MouseMoveEvent, _, cx| {
                        let Some(drag) = this.panning else {
                            return;
                        };
                        if ev.pressed_button == Some(drag.button) {
                            this.pan = point(
                                drag.start_pan.x + (ev.position.x - drag.start_pos.x),
                                drag.start_pan.y + (ev.position.y - drag.start_pos.y),
                            );
                        } else {
                            this.panning = None;
                        }
                        cx.notify();
                    }))
                    .on_mouse_up(
                        MouseButton::Middle,
                        cx.listener(|this, _, _, cx| {
                            if this.panning.take().is_some() {
                                cx.notify();
                            }
                        }),
                    )
                    .on_mouse_up_out(
                        MouseButton::Middle,
                        cx.listener(|this, _, _, cx| {
                            if this.panning.take().is_some() {
                                cx.notify();
                            }
                        }),
                    )
                    .on_mouse_up(
                        MouseButton::Left,
                        cx.listener(|this, _, _, cx| {
                            if this.panning.take().is_some() {
                                cx.notify();
                            }
                        }),
                    )
                    .on_mouse_up_out(
                        MouseButton::Left,
                        cx.listener(|this, _, _, cx| {
                            if this.panning.take().is_some() {
                                cx.notify();
                            }
                        }),
                    )
                    .child(
                        canvas(
                            move |bounds, _, _| {
                                bounds_cell.set(bounds);
                            },
                            |_, _, _, _| {},
                        )
                        .absolute()
                        .inset_0(),
                    )
                    .child(
                        div()
                            .absolute()
                            .left(px(img_left))
                            .top(px(img_top))
                            .w(px(display_w))
                            .h(px(display_h))
                            .child(
                                img(ImageSource::Image(self.image.clone()))
                                    .w_full()
                                    .h_full()
                                    .object_fit(ObjectFit::Contain),
                            ),
                    ),
            )
            .child(
                h_flex()
                    .w_full()
                    .h(px(28.0))
                    .flex_shrink_0()
                    .px_3()
                    .justify_between()
                    .items_center()
                    .bg(palette.surface)
                    .border_t_1()
                    .border_color(palette.border)
                    .text_xs()
                    .text_color(palette.text_muted)
                    .child("Scroll to zoom · Middle-click drag to pan · Double-click to reset")
                    .child(zoom_readout),
            )
    }
}

/// Opens a large centered Image Lightbox dialog for an issue/PR/comment image.
pub fn open_image_lightbox(
    image: Arc<Image>,
    natural_size: Option<(u32, u32)>,
    alt: String,
    url: String,
    workspace_model: Entity<WorkspaceModel>,
    window: &mut Window,
    cx: &mut App,
) {
    let vp = window.viewport_size();
    let dialog_w = (f32::from(vp.width) * 0.88).clamp(480.0, 1200.0);
    let title: SharedString = if alt.trim().is_empty() {
        "Image preview".into()
    } else {
        alt.into()
    };
    let dialog_id = Rc::new(Cell::new(None));
    let view = cx.new(|cx| ImageLightboxView {
        image,
        natural_size,
        title,
        url,
        workspace_model,
        zoom_mode: ZoomMode::Fit,
        pan: point(px(0.0), px(0.0)),
        panning: None,
        canvas_bounds: Rc::new(Cell::new(Bounds::default())),
        focus_handle: cx.focus_handle(),
        needs_initial_focus: Cell::new(true),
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
    fn zoom_around_cursor_keeps_cursor_anchor_stationary() {
        let old_pan = point(px(10.0), px(-20.0));
        let cursor = point(px(50.0), px(40.0));
        let new_pan = zoom_around_cursor(1.0, 2.0, old_pan, cursor);
        // With 2x zoom around cursor=(50, 40), (cursor - pan) halves? No, image doubles so
        // offset from cursor doubles: new_pan = cursor - 2 * (cursor - old_pan)
        // = (50 - 2*40, 40 - 2*60) = (-30, -80).
        assert!((f32::from(new_pan.x) - (-30.0)).abs() < 0.01);
        assert!((f32::from(new_pan.y) - (-80.0)).abs() < 0.01);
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
