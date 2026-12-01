//! GitHub image & avatar fetching cache (`Core::fetch_github_image`) and large Image Lightbox dialog.

use std::collections::{HashMap, VecDeque};
use std::sync::Arc;

use base64::Engine as _;
use gpui_kit::component::button::Button;
use gpui_kit::component::{
    ActiveTheme as _, IconName, Sizable as _, WindowExt as _, h_flex,
    scroll::ScrollableElement as _, v_flex,
};
use gpui_kit::{
    App, AppContext as _, Context, Entity, Global, Image, ImageFormat, ImageSource,
    InteractiveElement as _, IntoElement, ObjectFit, ParentElement as _, Render, SharedString,
    Styled as _, StyledImage as _, Window, div, img, px,
};
use oxide_core::SignedImage;

use crate::assets::LucideIcon;
use crate::bridge::CoreGlobal;
use crate::theme::OxideTheme;
use crate::workspace::model::WorkspaceModel;

/// Maximum concurrent `fetch_github_image` calls (each holds a blocking thread & HTTP request).
pub const MAX_IMAGE_FETCHES: usize = 4;
const MAX_CACHE_BYTES: usize = 48 * 1024 * 1024;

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

#[derive(Clone)]
pub enum ImageEntry {
    Loading,
    Loaded { image: Arc<Image>, bytes_len: usize },
    Failed,
}

#[derive(Clone)]
struct PendingFetch {
    project_id: u32,
    cache_key: String,
    fetch_url: String,
}

/// Global retained cache of GitHub images and avatars decoded from `Core::fetch_github_image`.
pub struct GithubImageCache {
    entries: HashMap<String, ImageEntry>,
    order: VecDeque<String>,
    total_bytes: usize,
    in_flight: usize,
    queue: VecDeque<PendingFetch>,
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
            total_bytes: 0,
            in_flight: 0,
            queue: VecDeque::new(),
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
        if self.entries.contains_key(&cache_key) {
            return;
        }
        self.entries.insert(cache_key.clone(), ImageEntry::Loading);
        self.queue.push_back(PendingFetch {
            project_id,
            cache_key,
            fetch_url,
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
                let fetch_url = req.fetch_url.clone();
                let pid = req.project_id;
                let decoded = cx
                    .background_executor()
                    .spawn(async move {
                        let data_url = core.fetch_github_image(pid, &fetch_url).ok()?;
                        decode_data_url_image_with_len(&data_url)
                    })
                    .await;

                let _updated = weak.update(cx, |this, cx| {
                    this.in_flight = this.in_flight.saturating_sub(1);
                    if let Some((image, bytes_len)) = decoded {
                        this.insert_loaded(req.cache_key, image, bytes_len);
                    } else {
                        this.entries.insert(req.cache_key, ImageEntry::Failed);
                    }
                    this.pump(cx);
                    cx.notify();
                });
            })
            .detach();
        }
    }

    fn insert_loaded(&mut self, key: String, image: Arc<Image>, bytes_len: usize) {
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
        self.entries
            .insert(key, ImageEntry::Loaded { image, bytes_len });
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
pub fn avatar_url_for_login(login: &str, size_px: u32) -> Option<String> {
    let clean = login.trim().trim_start_matches("app/");
    if clean.is_empty()
        || !clean
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_' || b == b'.')
    {
        return None;
    }
    Some(format!(
        "https://avatars.githubusercontent.com/{clean}?size={}",
        size_px.saturating_mul(2).max(32)
    ))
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

/// Decodes a `data:image/<fmt>;base64,<payload>` URL into a GPUI [`Image`].
pub fn decode_data_url_image(data_url: &str) -> Option<Arc<Image>> {
    decode_data_url_image_with_len(data_url).map(|(img, _)| img)
}

fn decode_data_url_image_with_len(data_url: &str) -> Option<(Arc<Image>, usize)> {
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
    Some((Arc::new(Image::from_bytes(format, bytes)), len))
}

/// Retained view for the full-size Image Lightbox dialog.
struct ImageLightboxView {
    image: Arc<Image>,
    url: String,
    workspace_model: Entity<WorkspaceModel>,
    /// `0.0` means Fit to dialog viewport; positive values are explicit zoom multipliers (`1.0`, `1.5`, `2.0`).
    zoom: f32,
}

impl Render for ImageLightboxView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let palette = OxideTheme::read(cx).palette;
        let vp = window.viewport_size();
        let max_h = (f32::from(vp.height) * 0.70).max(280.0);
        let max_w = (f32::from(vp.width) * 0.84).clamp(440.0, 1140.0);
        let is_fit = self.zoom == 0.0;
        let zoom_label = if is_fit {
            "Fit".to_string()
        } else {
            format!("{}%", (self.zoom * 100.0).round() as u32)
        };
        let url = self.url.clone();
        let wm = self.workspace_model.clone();

        v_flex()
            .id("github-image-lightbox")
            .w_full()
            .gap_2p5()
            .child(
                h_flex()
                    .w_full()
                    .justify_between()
                    .items_center()
                    .gap_2()
                    .child(
                        h_flex()
                            .gap_1()
                            .items_center()
                            .child(
                                Button::new("lightbox-fit")
                                    .xsmall()
                                    .outline()
                                    .label("Fit")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.zoom = 0.0;
                                        cx.notify();
                                    })),
                            )
                            .child(
                                Button::new("lightbox-zoom-100")
                                    .xsmall()
                                    .outline()
                                    .label("100%")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.zoom = 1.0;
                                        cx.notify();
                                    })),
                            )
                            .child(
                                Button::new("lightbox-zoom-in")
                                    .xsmall()
                                    .outline()
                                    .icon(LucideIcon::ZoomIn)
                                    .tooltip("Zoom in")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.zoom = if this.zoom == 0.0 {
                                            1.25
                                        } else {
                                            (this.zoom + 0.5).min(3.0)
                                        };
                                        cx.notify();
                                    })),
                            )
                            .child(
                                div()
                                    .px_1p5()
                                    .text_xs()
                                    .text_color(theme.muted_foreground)
                                    .child(zoom_label),
                            ),
                    )
                    .child(
                        Button::new("lightbox-open-browser")
                            .xsmall()
                            .outline()
                            .icon(IconName::ExternalLink)
                            .label("Open in browser")
                            .on_click(move |_, window, cx| {
                                wm.update(cx, |m, cx| m.open_external_link(&url, window, cx));
                            }),
                    ),
            )
            .child(
                div()
                    .id("lightbox-image-viewport")
                    .w_full()
                    .h(px(max_h))
                    .rounded(theme.radius)
                    .border_1()
                    .border_color(palette.border)
                    .bg(palette.background)
                    .overflow_scrollbar()
                    .flex()
                    .items_center()
                    .justify_center()
                    .p_2()
                    .child(if is_fit {
                        img(ImageSource::Image(self.image.clone()))
                            .w_full()
                            .h_full()
                            .object_fit(ObjectFit::Contain)
                            .into_any_element()
                    } else {
                        let target_w = max_w * self.zoom;
                        let target_h = max_h * self.zoom;
                        div()
                            .w(px(target_w))
                            .h(px(target_h))
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(
                                img(ImageSource::Image(self.image.clone()))
                                    .w_full()
                                    .h_full()
                                    .object_fit(ObjectFit::Contain),
                            )
                            .into_any_element()
                    }),
            )
    }
}

/// Opens a large centered Image Lightbox dialog for an issue/PR/comment image.
pub fn open_image_lightbox(
    image: Arc<Image>,
    alt: String,
    url: String,
    workspace_model: Entity<WorkspaceModel>,
    window: &mut Window,
    cx: &mut App,
) {
    let vp = window.viewport_size();
    let dialog_w = (f32::from(vp.width) * 0.88).clamp(480.0, 1180.0);
    let title: SharedString = if alt.trim().is_empty() {
        "Image preview".into()
    } else {
        alt.into()
    };
    let view = cx.new(|_| ImageLightboxView {
        image,
        url,
        workspace_model,
        zoom: 0.0,
    });

    window.open_dialog(cx, move |dialog, _, _| {
        dialog
            .title(title.clone())
            .w(px(dialog_w))
            .centered()
            .overlay(true)
            .overlay_closable(true)
            .keyboard(true)
            .close_button(true)
            .child(view.clone())
    });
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
    fn builds_avatar_urls_and_decodes_png_data_url() {
        assert_eq!(
            avatar_url_for_login("app/dependabot", 20).as_deref(),
            Some("https://avatars.githubusercontent.com/dependabot?size=40")
        );
        assert!(avatar_url_for_login("bad/login", 20).is_none());
        let decoded = decode_data_url_image("data:image/gif;base64,R0lGODlh");
        assert!(decoded.is_some());
    }
}
