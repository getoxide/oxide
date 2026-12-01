//! Circular GitHub user avatar with async image loading and initial fallback.

use gpui_kit::component::StyledExt as _;
use gpui_kit::{
    AnyElement, App, ImageSource, IntoElement as _, ObjectFit, ParentElement as _, Styled as _,
    StyledImage as _, div, img, px,
};

use super::images::{GithubImageCache, ImageEntry, avatar_url_for_login, request_cached_image};
use crate::theme::OxideTheme;

/// Renders a circular GitHub user avatar (`size_px` diameter), fetching via [`GithubImageCache`]
/// when `project_id` is available and falling back to the user's initial until loaded.
pub fn render_avatar(
    login: &str,
    size_px: f32,
    project_id: Option<u32>,
    cx: &mut App,
) -> AnyElement {
    let palette = OxideTheme::read(cx).palette;
    let clean = login.trim().trim_start_matches("app/");
    let initial = clean
        .chars()
        .next()
        .map(|c| c.to_uppercase().collect::<String>())
        .unwrap_or_else(|| "?".to_string());

    if let (Some(pid), Some(url)) = (project_id, avatar_url_for_login(login, size_px as u32)) {
        let cache_key = format!("avatar:{clean}:{}", (size_px as u32).max(16));
        if let Some(cache) = GithubImageCache::try_entity(cx) {
            let entry = cache.read(cx).get(&cache_key).cloned();
            match entry {
                Some(ImageEntry::Loaded { image, .. }) => {
                    return img(ImageSource::Image(image))
                        .size(px(size_px))
                        .rounded_full()
                        .flex_shrink_0()
                        .object_fit(ObjectFit::Cover)
                        .bg(palette.element)
                        .into_any_element();
                }
                Some(ImageEntry::Loading | ImageEntry::Failed) => {}
                None => {
                    request_cached_image(pid, cache_key, url, cx);
                }
            }
        }
    }

    let font_px = (size_px * 0.48).round().max(9.0);
    div()
        .size(px(size_px))
        .rounded_full()
        .flex_shrink_0()
        .bg(palette.element)
        .flex()
        .items_center()
        .justify_center()
        .text_size(px(font_px))
        .font_semibold()
        .text_color(palette.text_muted)
        .child(initial)
        .into_any_element()
}
