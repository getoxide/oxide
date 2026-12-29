//! The size, zoom and movement limits of the image viewer (#1008), on every surface that shows it.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::disallowed_methods,
    reason = "integration tests: a failed unwrap or panic is a test failure"
)]

use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{
    AnyWindowHandle, App, AppContext as _, Bounds, Context, Entity, Image, ImageFormat,
    InteractiveElement as _, IntoElement, Modifiers, MouseButton, MouseDownEvent, MouseMoveEvent,
    MouseUpEvent, ParentElement as _, PinchEvent, Pixels, PlatformInput, Point, Render,
    ScrollDelta, ScrollEvent, Size, StatefulInteractiveElement as _, Styled as _, TestAppContext,
    TestSupportExt as _, TouchPhase, Window, WindowBounds, WindowOptions, div, point, px, size,
};
use oxide_code_ui::workbench::CodeWorkbenchView;
use oxide_core::Core;
use oxide_ui::storage::UiStorage;
use oxide_ui::widgets::image_inspection::ImageInspectionState;
use oxide_ui::widgets::image_lightbox::ImageLightbox;

struct Host;

impl Render for Host {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().size_full()
    }
}

fn png(width: u32, height: u32) -> Vec<u8> {
    let mut bytes = std::io::Cursor::new(Vec::new());
    image::DynamicImage::ImageRgb8(image::RgbImage::from_pixel(
        width,
        height,
        image::Rgb([40, 80, 120]),
    ))
    .write_to(&mut bytes, image::ImageFormat::Png)
    .expect("encode PNG");
    bytes.into_inner()
}

/// A JPEG stored as `width` × `height` that its EXIF orientation turns by 90°, as phones save photos.
fn turned_jpeg(width: u32, height: u32) -> Vec<u8> {
    let mut bytes = std::io::Cursor::new(Vec::new());
    image::DynamicImage::ImageRgb8(image::RgbImage::new(width, height))
        .write_to(&mut bytes, image::ImageFormat::Jpeg)
        .expect("encode JPEG");
    let mut bytes = bytes.into_inner();
    let exif = b"\xFF\xE1\x00\x22Exif\0\0MM\0\x2A\0\0\0\x08\0\x01\x01\x12\0\x03\0\0\0\x01\0\x06\0\0\0\0\0\0";
    bytes.splice(2..2, exif.iter().copied());
    bytes
}

fn svg(width: u32, height: u32) -> String {
    format!(
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="{width}" height="{height}"><rect width="{width}" height="{height}" fill="#336699"/></svg>"##
    )
}

fn open_window<V: Render + 'static>(
    cx: &mut TestAppContext,
    build: impl FnOnce(&mut Window, &mut App) -> Entity<V> + 'static,
) -> (AnyWindowHandle, Entity<V>) {
    use std::future::Future as _;
    let task = cx.update(|cx| {
        gpui_kit::open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                    Point::default(),
                    size(px(1000.), px(700.)),
                ))),
                ..Default::default()
            },
            cx,
            build,
        )
    });
    cx.run_until_parked();
    let mut task = std::pin::pin!(task);
    match task
        .as_mut()
        .poll(&mut std::task::Context::from_waker(std::task::Waker::noop()))
    {
        std::task::Poll::Ready(opened) => opened.expect("open test window"),
        std::task::Poll::Pending => panic!("open_window task did not finish"),
    }
}

/// One open viewer, driven only through the window it is in.
struct Viewer {
    handle: AnyWindowHandle,
    prefix: &'static str,
    _core: Arc<Core>,
    _home: tempfile::TempDir,
}

impl Viewer {
    /// Opens `name` in a tab of the Code workspace.
    fn tab(cx: &mut TestAppContext, name: &'static str, content: &[u8]) -> Self {
        let home = tempfile::tempdir().expect("tempdir");
        let core = Arc::new(Core::open(home.path()).expect("open core"));
        let repo = home.path().join("repo");
        std::fs::create_dir_all(&repo).expect("create repo");
        std::fs::write(repo.join(name), content).expect("write file");
        let project = core
            .add_project(repo.to_str().expect("utf8 path"))
            .expect("add project");
        cx.update(|cx| {
            oxide_ui::init(&core, UiStorage::in_memory(), |_| false, cx);
            oxide_code_ui::init(cx);
        });
        let (handle, workbench) = open_window(cx, move |_, cx| {
            cx.new(|cx| CodeWorkbenchView::new(project.id, project.path, Rc::new(|_, _| {}), cx))
        });
        cx.update_window(handle, |_, window, cx| {
            workbench.update(cx, |view, cx| {
                view.open_file(name.to_string(), true, window, cx);
            });
        })
        .expect("open file");
        Self::settled(cx, handle, "image", core, home)
    }

    /// Opens the image viewer over an empty window.
    fn lightbox(
        cx: &mut TestAppContext,
        open: impl FnOnce(&mut Window, &mut App) + 'static,
    ) -> Self {
        let home = tempfile::tempdir().expect("tempdir");
        let core = Arc::new(Core::open(home.path()).expect("open core"));
        cx.update(|cx| {
            oxide_ui::init(&core, UiStorage::in_memory(), |_| false, cx);
            oxide_code_ui::init(cx);
        });
        let (handle, _) = open_window(cx, |_, cx| cx.new(|_| Host));
        cx.update_window(handle, |_, window, cx| open(window, cx))
            .expect("open lightbox");
        Self::settled(cx, handle, "lightbox", core, home)
    }

    fn local_image(cx: &mut TestAppContext, width: u32, height: u32) -> Self {
        Self::lightbox(cx, move |window, cx| {
            ImageLightbox::new(
                Arc::new(Image::from_bytes(ImageFormat::Png, png(width, height))),
                Some((width, height)),
            )
            .open(window, cx);
        })
    }

    fn settled(
        cx: &mut TestAppContext,
        handle: AnyWindowHandle,
        prefix: &'static str,
        core: Arc<Core>,
        home: tempfile::TempDir,
    ) -> Self {
        cx.run_until_parked();
        let viewer = Self {
            handle,
            prefix,
            _core: core,
            _home: home,
        };
        if prefix == "lightbox" {
            // Lets the opening animation end.
            for _ in 0..8 {
                cx.executor().advance_clock(Duration::from_millis(50));
                viewer.act(cx, |window, cx| {
                    window.simulate_next_frame(cx);
                    window.render_frame(cx);
                });
            }
        }
        viewer
    }

    fn id(&self, control: &str) -> String {
        format!("{}-{control}", self.prefix)
    }

    fn act<R>(
        &self,
        cx: &mut TestAppContext,
        action: impl FnOnce(&mut Window, &mut App) -> R,
    ) -> R {
        let result = cx
            .update_window(self.handle, |_, window, cx| action(window, cx))
            .expect("viewer window");
        cx.run_until_parked();
        result
    }

    fn click(&self, cx: &mut TestAppContext, control: &str) {
        let id = self.id(control);
        self.act(cx, |window, cx| window.click(id, cx));
    }

    fn bounds(&self, cx: &mut TestAppContext, element: &str) -> Bounds<Pixels> {
        let id = self.id(element);
        self.act(cx, |window, _| window.find(id).bounds())
    }

    fn view(&self, cx: &mut TestAppContext) -> Bounds<Pixels> {
        self.bounds(cx, "inspection-viewport")
    }

    /// The view without the room kept free for what floats over it, 2.5 × 6 rem in a tab and
    /// 3 × 6.5 rem in the lightbox. An image opens no larger than this.
    fn free_room(&self, cx: &mut TestAppContext) -> Size<Pixels> {
        let view = self.view(cx).size;
        let (width, height) = match self.prefix {
            "lightbox" => (48., 104.),
            _ => (40., 96.),
        };
        size(view.width - px(width), view.height - px(height))
    }

    fn image(&self, cx: &mut TestAppContext) -> Bounds<Pixels> {
        self.bounds(cx, "inspection-content")
    }

    fn percentage(&self, cx: &mut TestAppContext) -> String {
        let id = self.id("zoom-readout");
        self.act(cx, |window, _| {
            window.find(id).label().expect("zoom readout").to_string()
        })
    }

    fn zoom_out_is_disabled(&self, cx: &mut TestAppContext) -> bool {
        let id = self.id("zoom-out");
        self.act(cx, |window, _| window.find(id).disabled() == Some(true))
    }

    /// Which of "Fit" and "1:1" the viewer marks as the current size.
    fn selected_sizes(&self, cx: &mut TestAppContext) -> Vec<&'static str> {
        let mut sizes = vec!["fit", "zoom-100"];
        sizes.retain(|control| {
            let id = self.id(control);
            self.act(cx, |window, _| window.find(id).selected() == Some(true))
        });
        sizes
    }

    fn pinch(&self, cx: &mut TestAppContext, position: Point<Pixels>, delta: f32) {
        self.act(cx, |window, cx| {
            window.dispatch_event(
                PlatformInput::Pinch(PinchEvent {
                    position,
                    delta,
                    modifiers: Modifiers::default(),
                    phase: TouchPhase::Moved,
                }),
                cx,
            );
            window.render_frame(cx);
        });
    }

    fn scroll(&self, cx: &mut TestAppContext, delta: ScrollDelta, modifiers: Modifiers) {
        let position = self.view(cx).center();
        self.act(cx, |window, cx| {
            window.dispatch_event(
                PlatformInput::Scroll(ScrollEvent {
                    position,
                    delta,
                    modifiers,
                    ..Default::default()
                }),
                cx,
            );
            window.render_frame(cx);
        });
    }

    /// Oxide spreads each wheel step over the next frames, so this draws some of them.
    fn wheel(&self, cx: &mut TestAppContext, lines: f32) {
        self.scroll(
            cx,
            ScrollDelta::Lines(point(0., lines)),
            Modifiers::default(),
        );
        for _ in 0..30 {
            cx.executor().advance_clock(Duration::from_millis(16));
            self.act(cx, |window, cx| {
                window.simulate_next_frame(cx);
                window.render_frame(cx);
            });
        }
    }

    fn two_finger_scroll(&self, cx: &mut TestAppContext, x: f32, y: f32) {
        self.scroll(
            cx,
            ScrollDelta::Pixels(point(px(x), px(y))),
            Modifiers::default(),
        );
    }

    fn press(&self, cx: &mut TestAppContext, key: &str) {
        cx.simulate_keystrokes(self.handle, key);
        cx.run_until_parked();
    }

    fn mouse_down(&self, cx: &mut TestAppContext, button: MouseButton, position: Point<Pixels>) {
        self.act(cx, |window, cx| {
            window.dispatch_event(
                PlatformInput::MouseDown(MouseDownEvent {
                    button,
                    position,
                    modifiers: Modifiers::default(),
                    click_count: 1,
                    first_mouse: false,
                }),
                cx,
            );
        });
    }

    fn mouse_move(&self, cx: &mut TestAppContext, button: MouseButton, position: Point<Pixels>) {
        self.act(cx, |window, cx| {
            window.dispatch_event(
                PlatformInput::MouseMove(MouseMoveEvent {
                    position,
                    pressed_button: Some(button),
                    modifiers: Modifiers::default(),
                }),
                cx,
            );
            window.render_frame(cx);
        });
    }

    fn drag(&self, cx: &mut TestAppContext, button: MouseButton, x: f32, y: f32) {
        let from = self.view(cx).center();
        let to = from + point(px(x), px(y));
        self.mouse_down(cx, button, from);
        self.mouse_move(cx, button, to);
        self.act(cx, |window, cx| {
            window.dispatch_event(
                PlatformInput::MouseUp(MouseUpEvent {
                    button,
                    position: to,
                    modifiers: Modifiers::default(),
                    click_count: 1,
                }),
                cx,
            );
            window.render_frame(cx);
        });
    }

    fn double_click_at(&self, cx: &mut TestAppContext, position: Point<Pixels>) {
        let view = self.view(cx);
        let id = self.id("inspection-viewport");
        self.act(cx, |window, cx| {
            window.click_with_options(
                id,
                gpui_kit::test::ClickOptions::new()
                    .with_count(2)
                    .with_offset(position - view.origin),
                cx,
            );
        });
    }

    /// The rule behind every movement limit: on each axis the image is centred when it fits, and
    /// covers the view from edge to edge when it does not.
    #[track_caller]
    fn assert_within_limits(&self, cx: &mut TestAppContext, step: &str) {
        let (view, image) = (self.view(cx), self.image(cx));
        for (axis, view_start, view_end, start, end) in [
            ("x", view.left(), view.right(), image.left(), image.right()),
            ("y", view.top(), view.bottom(), image.top(), image.bottom()),
        ] {
            if end - start <= view_end - view_start + px(1.) {
                let drift = (start + end) - (view_start + view_end);
                assert!(
                    drift.abs() <= px(2.),
                    "{step}: not centred on {axis}: image {image:?} in {view:?}"
                );
            } else {
                assert!(
                    start <= view_start + px(1.) && end >= view_end - px(1.),
                    "{step}: empty space on {axis}: image {image:?} in {view:?}"
                );
            }
        }
    }
}

#[track_caller]
fn assert_size(actual: Size<Pixels>, width: f32, height: f32, what: &str) {
    assert!(
        (actual.width - px(width)).abs() <= px(1.) && (actual.height - px(height)).abs() <= px(1.),
        "{what}: expected {width} × {height}, got {actual:?}"
    );
}

#[track_caller]
fn assert_same_place(actual: Bounds<Pixels>, expected: Bounds<Pixels>, what: &str) {
    assert!(
        (actual.origin.x - expected.origin.x).abs() <= px(1.)
            && (actual.origin.y - expected.origin.y).abs() <= px(1.),
        "{what}: expected {expected:?}, got {actual:?}"
    );
    assert_size(
        actual.size,
        expected.size.width.into(),
        expected.size.height.into(),
        what,
    );
}

/// Opens at the standard size, and stays there whatever the user does except zooming in.
fn check_small_image(cx: &mut TestAppContext, viewer: &Viewer, surface: &str) {
    assert_size(viewer.image(cx).size, 765., 210., surface);
    assert_eq!(viewer.percentage(cx), "100%", "{surface}");
    assert!(viewer.zoom_out_is_disabled(cx), "{surface}");
    let opening = viewer.image(cx);
    viewer.assert_within_limits(cx, surface);
    viewer.two_finger_scroll(cx, 60., 40.);
    viewer.click(cx, "zoom-out");
    assert_same_place(viewer.image(cx), opening, surface);
}

#[gpui_kit::test]
fn a_local_image_opens_at_the_standard_size(cx: &mut TestAppContext) {
    let viewer = Viewer::local_image(cx, 510, 140);
    check_small_image(cx, &viewer, "local image");
}

#[gpui_kit::test]
fn a_github_image_opens_at_the_standard_size(cx: &mut TestAppContext) {
    let viewer = Viewer::lightbox(cx, |window, cx| {
        ImageLightbox::new(
            Arc::new(Image::from_bytes(ImageFormat::Png, png(510, 140))),
            Some((510, 140)),
        )
        .browser_url("https://example.com/remote.png")
        .open(window, cx);
    });
    check_small_image(cx, &viewer, "GitHub image");
}

#[gpui_kit::test]
fn a_rendered_diagram_opens_at_the_standard_size(cx: &mut TestAppContext) {
    let viewer = Viewer::lightbox(cx, |window, cx| {
        let diagram = cx
            .svg_renderer()
            .render_single_frame(svg(510, 140).as_bytes(), 1.0)
            .expect("render diagram");
        ImageLightbox::new(diagram, Some((510, 140))).open(window, cx);
    });
    check_small_image(cx, &viewer, "rendered diagram");
}

#[gpui_kit::test]
fn an_image_tab_opens_at_the_standard_size_and_shows_the_file_dimensions(cx: &mut TestAppContext) {
    let viewer = Viewer::tab(cx, "small.png", &png(510, 140));
    check_small_image(cx, &viewer, "image tab");
    let status = viewer.act(cx, |window, _| {
        window
            .find("raster-image-status")
            .label()
            .expect("status")
            .to_string()
    });
    assert!(status.contains("510 × 140 px"), "{status}");
    assert!(status.ends_with("100%"), "{status}");
}

#[gpui_kit::test]
fn an_svg_tab_opens_at_the_standard_size(cx: &mut TestAppContext) {
    let viewer = Viewer::tab(cx, "small.svg", svg(510, 140).as_bytes());
    check_small_image(cx, &viewer, "SVG tab");
}

#[gpui_kit::test]
fn a_mermaid_tab_keeps_the_same_limits(cx: &mut TestAppContext) {
    let viewer = Viewer::tab(cx, "flow.mmd", b"flowchart LR\n  A[Start] --> B[End]\n");
    let opening = viewer.image(cx);
    let status = viewer.act(cx, |window, _| {
        let status = window.find("mermaid-image-status");
        status.label().expect("image status").to_string()
    });
    let mut sides = status
        .split(" · ")
        .nth(1)
        .and_then(|dimensions| dimensions.strip_suffix(" px"))
        .expect("diagram dimensions")
        .split(" × ")
        .map(|side| side.parse::<f32>().expect("side in pixels") * 1.5);
    let (width, height) = (sides.next().expect("width"), sides.next().expect("height"));
    assert_eq!(viewer.percentage(cx), "100%");
    assert_size(opening.size, width, height, "diagram at the standard size");
    assert!(viewer.zoom_out_is_disabled(cx));
    viewer.two_finger_scroll(cx, 60., 40.);
    assert_same_place(viewer.image(cx), opening, "scroll at the opening size");
    for _ in 0..12 {
        viewer.click(cx, "zoom-in");
    }
    viewer.two_finger_scroll(cx, -9000., 9000.);
    viewer.assert_within_limits(cx, "zoomed Mermaid tab");
    viewer.click(cx, "fit");
    assert_same_place(viewer.image(cx), opening, "Fit");
}

#[gpui_kit::test]
fn a_large_image_opens_at_the_largest_size_that_shows_all_of_it(cx: &mut TestAppContext) {
    let viewer = Viewer::local_image(cx, 2000, 1500);
    let opening = viewer.image(cx);
    let height = f32::from(viewer.free_room(cx).height);
    assert_size(opening.size, height * 4. / 3., height, "opening size");
    assert_eq!(
        viewer.percentage(cx),
        format!("{}%", (height / 2250. * 100.).round())
    );
    viewer.assert_within_limits(cx, "opening");

    viewer.click(cx, "zoom-100");
    assert_eq!(viewer.percentage(cx), "100%");
    assert_size(viewer.image(cx).size, 3000., 2250., "1:1");
    assert_eq!(viewer.selected_sizes(cx), ["zoom-100"]);
    assert!(!viewer.zoom_out_is_disabled(cx));
    viewer.assert_within_limits(cx, "1:1");

    viewer.click(cx, "fit");
    assert_same_place(viewer.image(cx), opening, "Fit");
    assert_eq!(viewer.selected_sizes(cx), ["fit"]);
    assert!(viewer.zoom_out_is_disabled(cx));
}

#[gpui_kit::test]
fn every_input_stops_zooming_out_at_the_opening_size(cx: &mut TestAppContext) {
    let viewer = Viewer::local_image(cx, 2000, 1500);
    let opening = viewer.image(cx);
    let center = viewer.view(cx).center();
    let ctrl = Modifiers {
        control: true,
        ..Default::default()
    };
    for input in ["pinch", "wheel", "ctrl-scroll", "button", "key"] {
        for _ in 0..4 {
            viewer.click(cx, "zoom-in");
        }
        viewer.two_finger_scroll(cx, 200., 100.);
        assert!(viewer.image(cx).size.width > opening.size.width * 2.);
        for _ in 0..20 {
            match input {
                "pinch" => viewer.pinch(cx, center + point(px(90.), px(-60.)), -0.3),
                "wheel" => viewer.wheel(cx, -10.),
                "ctrl-scroll" => {
                    viewer.scroll(cx, ScrollDelta::Pixels(point(px(0.), px(-120.))), ctrl);
                }
                "button" => viewer.click(cx, "zoom-out"),
                _ => viewer.press(cx, "-"),
            }
            viewer.assert_within_limits(cx, input);
        }
        assert_same_place(viewer.image(cx), opening, input);
        assert!(viewer.zoom_out_is_disabled(cx), "{input}");
    }
}

#[gpui_kit::test]
fn zooming_in_keeps_the_point_under_the_pointer_and_stops_at_a_maximum(cx: &mut TestAppContext) {
    let viewer = Viewer::local_image(cx, 2000, 1500);
    viewer.click(cx, "zoom-100");
    let pointer = viewer.view(cx).center() + point(px(130.), px(-70.));
    let under_pointer = |image: Bounds<Pixels>| {
        (
            (pointer.x - image.left()) / image.size.width,
            (pointer.y - image.top()) / image.size.height,
        )
    };
    let before = under_pointer(viewer.image(cx));
    viewer.pinch(cx, pointer, 0.4);
    let after = under_pointer(viewer.image(cx));
    assert_eq!(viewer.percentage(cx), "140%");
    assert!(
        (before.0 - after.0).abs() < 0.001 && (before.1 - after.1).abs() < 0.001,
        "{before:?} moved to {after:?}"
    );

    for _ in 0..30 {
        viewer.pinch(cx, pointer, 0.4);
    }
    assert_eq!(viewer.percentage(cx), "800%");
    viewer.assert_within_limits(cx, "maximum zoom");
}

#[gpui_kit::test]
fn a_double_click_zooms_in_and_a_second_one_returns_to_the_opening_size(cx: &mut TestAppContext) {
    for (width, height) in [(510, 140), (900, 330), (2000, 1500)] {
        let viewer = Viewer::local_image(cx, width, height);
        let opening = viewer.image(cx);
        let position = viewer.view(cx).center() + point(px(80.), px(20.));
        viewer.double_click_at(cx, position);
        assert!(
            viewer.image(cx).size.width >= opening.size.width * 1.2,
            "{width} × {height}: {:?} after {opening:?}",
            viewer.image(cx)
        );
        viewer.assert_within_limits(cx, "double click");
        viewer.double_click_at(cx, position);
        assert_same_place(viewer.image(cx), opening, "second double click");
    }
}

#[gpui_kit::test]
fn a_fully_visible_image_cannot_be_moved(cx: &mut TestAppContext) {
    let viewer = Viewer::local_image(cx, 200, 100);
    for zoom in ["100%", "125%"] {
        assert_eq!(viewer.percentage(cx), zoom);
        let resting = viewer.image(cx);
        viewer.drag(cx, MouseButton::Left, 80., 50.);
        assert_same_place(viewer.image(cx), resting, "left drag");
        viewer.drag(cx, MouseButton::Middle, 80., 50.);
        assert_same_place(viewer.image(cx), resting, "middle drag");
        viewer.two_finger_scroll(cx, 80., 50.);
        assert_same_place(viewer.image(cx), resting, "two-finger scroll");
        for key in ["left", "right", "up", "down"] {
            viewer.press(cx, key);
            assert_same_place(viewer.image(cx), resting, key);
        }
        viewer.click(cx, "zoom-in");
    }
}

#[gpui_kit::test]
fn an_image_wider_than_the_view_moves_only_sideways(cx: &mut TestAppContext) {
    let viewer = Viewer::local_image(cx, 510, 140);
    for _ in 0..3 {
        viewer.click(cx, "zoom-in");
    }
    let (view, before) = (viewer.view(cx), viewer.image(cx));
    assert!(before.size.width > view.size.width && before.size.height < view.size.height);
    viewer.two_finger_scroll(cx, 50., 50.);
    let after = viewer.image(cx);
    assert!((after.left() - before.left() - px(50.)).abs() <= px(1.));
    assert!((after.top() - before.top()).abs() <= px(1.));
    viewer.press(cx, "down");
    viewer.drag(cx, MouseButton::Left, 0., 90.);
    assert_same_place(viewer.image(cx), after, "vertical movement");
}

#[gpui_kit::test]
fn movement_stops_at_the_edges_with_every_input(cx: &mut TestAppContext) {
    let viewer = Viewer::local_image(cx, 2000, 1500);
    viewer.click(cx, "zoom-100");
    let view = viewer.view(cx);
    for input in ["scroll", "left drag", "middle drag", "keys"] {
        for direction in [1., -1.] {
            for _ in 0..60 {
                let distance = 200. * direction;
                match input {
                    "scroll" => viewer.two_finger_scroll(cx, distance, distance),
                    "left drag" => viewer.drag(cx, MouseButton::Left, distance, distance),
                    "middle drag" => viewer.drag(cx, MouseButton::Middle, distance, distance),
                    _ => {
                        let keys = if direction > 0. {
                            "left up"
                        } else {
                            "right down"
                        };
                        viewer.press(cx, keys);
                    }
                }
            }
            let image = viewer.image(cx);
            let gap = if direction > 0. {
                image.origin - view.origin
            } else {
                image.bottom_right() - view.bottom_right()
            };
            assert!(
                gap.x.abs() <= px(1.) && gap.y.abs() <= px(1.),
                "{input} {direction}: image {image:?} in {view:?}"
            );
        }
    }
}

#[gpui_kit::test]
fn zooming_during_a_drag_does_not_make_the_image_jump(cx: &mut TestAppContext) {
    let viewer = Viewer::local_image(cx, 2000, 1500);
    viewer.click(cx, "zoom-100");
    let start = viewer.view(cx).center() + point(px(150.), px(90.));
    viewer.mouse_down(cx, MouseButton::Left, start);
    let held = start + point(px(60.), px(40.));
    viewer.mouse_move(cx, MouseButton::Left, held);
    viewer.pinch(cx, held, 0.5);
    let zoomed = viewer.image(cx);
    viewer.mouse_move(cx, MouseButton::Left, held + point(px(5.), px(5.)));
    let moved = viewer.image(cx);
    assert!((moved.left() - zoomed.left() - px(5.)).abs() <= px(1.));
    assert!((moved.top() - zoomed.top() - px(5.)).abs() <= px(1.));
}

/// No input follows the resize: the viewer has to settle by itself.
#[gpui_kit::test]
fn resizing_the_window_keeps_the_image_within_the_limits(cx: &mut TestAppContext) {
    let viewer = Viewer::tab(cx, "large.png", &png(2000, 1500));
    let sizes = [(520., 420.), (1600., 1000.), (700., 900.), (1000., 700.)];
    let opening = viewer.image(cx);
    for (width, height) in sizes {
        cx.simulate_window_resize(viewer.handle, size(px(width), px(height)));
        cx.run_until_parked();
        viewer.assert_within_limits(cx, "resize at the opening size");
        assert!(viewer.zoom_out_is_disabled(cx));
        let (room, image) = (viewer.free_room(cx), viewer.image(cx).size);
        assert!(
            (room.width - image.width).abs() <= px(1.)
                || (room.height - image.height).abs() <= px(1.),
            "{width} × {height}: image {image:?} does not fill {room:?}"
        );
    }
    assert_same_place(viewer.image(cx), opening, "back to the first window size");

    viewer.click(cx, "zoom-in");
    viewer.click(cx, "zoom-in");
    for (width, height) in sizes {
        viewer.two_finger_scroll(cx, -5000., -5000.);
        cx.simulate_window_resize(viewer.handle, size(px(width), px(height)));
        cx.run_until_parked();
        viewer.assert_within_limits(cx, "resize while zoomed");
    }
}

/// For an image that fits, "1:1" and "Fit" are the same size, so they also resize alike.
#[gpui_kit::test]
fn one_to_one_at_the_opening_size_still_follows_the_window(cx: &mut TestAppContext) {
    let viewer = Viewer::tab(cx, "small.png", &png(510, 140));
    viewer.click(cx, "zoom-100");
    cx.simulate_window_resize(viewer.handle, size(px(500.), px(500.)));
    cx.run_until_parked();
    let (room, image) = (viewer.free_room(cx), viewer.image(cx).size);
    assert!((room.width - image.width).abs() <= px(1.));
    assert!(viewer.zoom_out_is_disabled(cx));
}

#[gpui_kit::test]
fn the_keyboard_still_works_after_the_zoom_out_button_disables_itself(cx: &mut TestAppContext) {
    let viewer = Viewer::local_image(cx, 510, 140);
    viewer.press(cx, "+");
    viewer.click(cx, "zoom-out");
    assert!(viewer.zoom_out_is_disabled(cx));
    viewer.press(cx, "+");
    assert_eq!(viewer.percentage(cx), "125%");
}

/// An SVG can declare neither a size nor a `viewBox`; the limits then follow the drawn image.
#[gpui_kit::test]
fn an_image_without_declared_dimensions_cannot_leave_the_view(cx: &mut TestAppContext) {
    let viewer = Viewer::lightbox(cx, |window, cx| {
        ImageLightbox::new(
            Arc::new(Image::from_bytes(ImageFormat::Png, png(510, 140))),
            None,
        )
        .open(window, cx);
    });
    cx.run_until_parked();
    assert_size(viewer.image(cx).size, 765., 210., "decoded size");
    let dimensions = viewer.act(cx, |window, _| {
        let dimensions = window.find("lightbox-dimensions");
        dimensions.label().map(ToString::to_string)
    });
    assert_eq!(dimensions.as_deref(), Some("510 × 140"));
    for _ in 0..4 {
        viewer.click(cx, "zoom-in");
    }
    viewer.two_finger_scroll(cx, 5000., 5000.);
    viewer.assert_within_limits(cx, "unknown dimensions");
}

/// Shows the zoom above the viewer, as the status bar of the Code workspace does.
struct ZoomLabel {
    inspection: Entity<ImageInspectionState>,
}

impl Render for ZoomLabel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let zoom = self.inspection.read(cx).zoom_percentage();
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(
                div()
                    .id("zoom-label")
                    .test_support()
                    .aria_label(format!("{zoom}%")),
            )
            .child(self.inspection.clone())
    }
}

/// The dimensions of such an image are known only while it is drawn, after the rest of the window.
#[gpui_kit::test]
fn the_window_learns_the_zoom_of_an_image_without_declared_dimensions(cx: &mut TestAppContext) {
    let home = tempfile::tempdir().expect("tempdir");
    let core = Arc::new(Core::open(home.path()).expect("open core"));
    cx.update(|cx| oxide_ui::init(&core, UiStorage::in_memory(), |_| false, cx));
    let image = |width, height| Arc::new(Image::from_bytes(ImageFormat::Png, png(width, height)));
    let small = image(510, 140);
    let (handle, host) = open_window(cx, |_, cx| {
        let inspection = cx.new(|cx| ImageInspectionState::new("image", small, None, cx));
        cx.new(|_| ZoomLabel { inspection })
    });
    let zoom = |cx: &mut TestAppContext, id: &'static str| {
        cx.run_until_parked();
        cx.update_window(handle, |_, window, _| {
            window.find(id).label().expect("zoom").to_string()
        })
        .expect("viewer window")
    };
    assert_eq!(zoom(cx, "zoom-label"), "100%");

    let inspection = cx.update(|cx| host.read(cx).inspection.clone());
    inspection.update(cx, |state, cx| state.set_image(image(2000, 1500), None, cx));
    let readout = zoom(cx, "image-zoom-readout");
    assert_ne!(readout, "100%", "the image does not fit");
    assert_eq!(zoom(cx, "zoom-label"), readout);
}

#[gpui_kit::test]
fn a_photo_turned_by_its_exif_orientation_fills_its_frame(cx: &mut TestAppContext) {
    let viewer = Viewer::tab(cx, "photo.jpg", &turned_jpeg(200, 100));
    assert_size(viewer.image(cx).size, 150., 300., "turned photo");
}
