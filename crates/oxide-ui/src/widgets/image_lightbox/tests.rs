use std::sync::Arc;
use std::time::Duration;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::notification::Notification;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{
    AnyWindowHandle, FocusHandle, Image, ImageFormat, Point, ScrollDelta, ScrollHandle, Size,
    TestAppContext, WindowBounds, WindowOptions,
};
use oxide_core::Core;

use super::*;

const LIGHTBOX: &str = "github-image-lightbox";
const IMAGE: &str = "lightbox-inspection-content";
const NATURAL_SIZE: (u32, u32) = (510, 140);
/// The size it opens at: 1.5 logical pixels per image pixel.
const OPENING_SIZE: Size<Pixels> = size(px(765.0), px(210.0));
/// How far any edge of the image may move in the first frame, out of some 590 points: about what
/// it moves in the frames after it.
const FIRST_STEP: f32 = 72.0;

/// A scrolling page with one image, drawn 255 × 70 at the end of a tall spacer.
struct Page {
    scroll: ScrollHandle,
    trigger: FocusHandle,
    caption: SharedString,
    browser_url: Option<String>,
    shows_image: bool,
}

impl Render for Page {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let origin = ImageOrigin::default();
        let probe = origin.probe("page-image-origin");
        let caption = self.caption.clone();
        let browser_url = self.browser_url.clone();
        div()
            .id("page")
            .test_support()
            .size_full()
            .overflow_y_scroll()
            .track_scroll(&self.scroll)
            .child(div().h(px(200.0)))
            .when(self.shows_image, |page| {
                page.child(
                    Button::new("page-image")
                        .ghost()
                        .track_focus(&self.trigger)
                        .relative()
                        .p_0()
                        .w(px(255.0))
                        .h(px(70.0))
                        .ml(px(40.0))
                        .on_click(move |_, window, cx| {
                            let image = Image::from_bytes(ImageFormat::Svg, SVG.into());
                            let mut lightbox =
                                ImageLightbox::new(Arc::new(image), Some(NATURAL_SIZE))
                                    .caption(caption.clone())
                                    .origin(origin.clone());
                            if let Some(url) = browser_url.clone() {
                                lightbox = lightbox.browser_url(url);
                            }
                            lightbox.open(window, cx);
                        })
                        .child(probe),
                )
            })
            .child(div().h(px(2000.0)))
    }
}

const SVG: &str = r#"<svg xmlns="http://www.w3.org/2000/svg" width="510" height="140"/>"#;

struct Fixture {
    window: AnyWindowHandle,
    page: Entity<Page>,
    _home: tempfile::TempDir,
}

impl Fixture {
    fn new(cx: &mut TestAppContext) -> Self {
        Self::with_page(cx, "A build pipeline", None)
    }

    fn with_page(cx: &mut TestAppContext, caption: &str, browser_url: Option<&str>) -> Self {
        let home = tempfile::tempdir().expect("tempdir");
        let core = Arc::new(Core::open(home.path()).expect("open core"));
        let caption = SharedString::from(caption.to_string());
        let browser_url = browser_url.map(str::to_string);
        let task = cx.update(|cx| {
            crate::init(&core, crate::storage::UiStorage::in_memory(), |_| false, cx);
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                    Point::default(),
                    // An odd size puts the centered dialog on half a point.
                    size(px(1001.0), px(701.0)),
                ))),
                ..Default::default()
            };
            gpui_kit::open_window(options, cx, |_, cx| {
                cx.new(|cx| Page {
                    scroll: ScrollHandle::new(),
                    trigger: cx.focus_handle().tab_stop(true),
                    caption,
                    browser_url,
                    shows_image: true,
                })
            })
        });
        cx.run_until_parked();
        let mut task = std::pin::pin!(task);
        let (window, page) = match task
            .as_mut()
            .poll(&mut std::task::Context::from_waker(std::task::Waker::noop()))
        {
            std::task::Poll::Ready(opened) => opened.expect("open test window"),
            std::task::Poll::Pending => panic!("the window did not open"),
        };
        let fixture = Self {
            window,
            page,
            _home: home,
        };
        fixture.frame(cx, 0);
        fixture
    }

    fn update<R>(
        &self,
        cx: &mut TestAppContext,
        update: impl FnOnce(&mut Window, &mut App) -> R,
    ) -> R {
        cx.update_window(self.window, |_, window, cx| update(window, cx))
            .expect("update window")
    }

    /// Lets `elapsed` milliseconds pass and draws the next frame.
    fn frame(&self, cx: &mut TestAppContext, elapsed: u64) {
        cx.executor().advance_clock(Duration::from_millis(elapsed));
        cx.run_until_parked();
        self.update(cx, |window, cx| {
            window.simulate_next_frame(cx);
            window.render_frame(cx);
        });
    }

    fn settle(&self, cx: &mut TestAppContext) {
        for _ in 0..8 {
            self.frame(cx, 50);
        }
    }

    fn click(&self, cx: &mut TestAppContext, id: &'static str) {
        self.update(cx, |window, cx| window.click(id, cx));
    }

    fn open(&self, cx: &mut TestAppContext) {
        self.click(cx, "page-image");
        self.settle(cx);
        assert!(self.is_open(cx));
    }

    fn is_open(&self, cx: &mut TestAppContext) -> bool {
        self.update(cx, |window, _| window.try_find(LIGHTBOX).is_some())
    }

    fn bounds(&self, cx: &mut TestAppContext, id: &'static str) -> Bounds<Pixels> {
        self.update(cx, |window, _| window.find(id).bounds())
    }

    fn drag(&self, cx: &mut TestAppContext, from: Point<Pixels>, to: Point<Pixels>) {
        self.update(cx, |window, cx| window.drag(from, to, cx));
    }
}

fn assert_near(actual: Bounds<Pixels>, expected: Bounds<Pixels>, tolerance: f32) {
    let near = |a: Pixels, b: Pixels| (f32::from(a) - f32::from(b)).abs() <= tolerance;
    assert!(
        near(actual.origin.x, expected.origin.x)
            && near(actual.origin.y, expected.origin.y)
            && near(actual.size.width, expected.size.width)
            && near(actual.size.height, expected.size.height),
        "{actual:?} is not near {expected:?}"
    );
}

#[gpui_kit::test]
fn covers_the_window_with_only_the_image_its_details_and_controls(cx: &mut TestAppContext) {
    let fixture = Fixture::new(cx);
    fixture.open(cx);

    fixture.update(cx, |window, _| {
        assert_eq!(
            window.find(LIGHTBOX).bounds(),
            Bounds::new(Point::default(), window.viewport_size())
        );
        assert_eq!(
            window.find("lightbox-caption-text").label(),
            Some("A build pipeline")
        );
        assert_eq!(
            window.find("lightbox-dimensions").label(),
            Some("510 × 140")
        );
        // Only images from GitHub have a page to open.
        assert!(window.try_find("lightbox-open-browser").is_none());
    });
}

#[gpui_kit::test]
fn names_every_control_and_reaches_it_with_the_keyboard(cx: &mut TestAppContext) {
    let fixture = Fixture::with_page(cx, "Chart", Some("https://github.com/a/b/c.png"));
    fixture.open(cx);

    // At the opening size there is nothing to zoom out to.
    fixture.update(cx, |window, cx| {
        assert_eq!(window.find("lightbox-zoom-out").disabled(), Some(true));
        window.press("=", cx);
    });
    let controls = [
        ("lightbox-open-browser", "Open in browser"),
        ("lightbox-close", "Close"),
        ("lightbox-zoom-out", "Zoom out"),
        ("lightbox-zoom-readout", "125%"),
        ("lightbox-zoom-in", "Zoom in"),
        ("lightbox-fit", "Fit"),
        ("lightbox-zoom-100", "1:1"),
    ];
    fixture.update(cx, |window, cx| {
        for (id, name) in controls {
            window.press("tab", cx);
            window.render_frame(cx);
            assert_eq!(window.find(id).label(), Some(name));
            assert_eq!(window.find(id).focused(), Some(true), "{id}");
        }
        // The keys work from any control, and the focus stays inside the lightbox.
        window.press("=", cx);
        window.render_frame(cx);
        assert_eq!(window.find("lightbox-zoom-readout").label(), Some("156%"));
        assert_eq!(window.find("lightbox-fit").selected(), Some(false));
        window.press("1", cx);
        window.render_frame(cx);
        // This image fits at 100%, so 1:1 is also its opening size.
        assert_eq!(window.find("lightbox-zoom-readout").label(), Some("100%"));
        assert_eq!(window.find("lightbox-fit").selected(), Some(true));
    });
}

#[gpui_kit::test]
fn the_keys_still_work_after_zoom_out_disables_itself_under_the_focus(cx: &mut TestAppContext) {
    let fixture = Fixture::new(cx);
    fixture.open(cx);
    fixture.update(cx, |window, cx| {
        window.press("=", cx);
        window.render_frame(cx);
        window.press("tab", cx);
        window.press("tab", cx);
        window.render_frame(cx);
        assert_eq!(window.find("lightbox-zoom-out").focused(), Some(true));
        window.press("enter", cx);
        window.render_frame(cx);
        assert_eq!(window.find("lightbox-zoom-out").disabled(), Some(true));
        window.press("=", cx);
        window.render_frame(cx);
        assert_eq!(window.find("lightbox-zoom-readout").label(), Some("125%"));
        window.press("escape", cx);
    });
    fixture.settle(cx);
    assert!(!fixture.is_open(cx));
}

#[gpui_kit::test]
fn keeps_everything_below_the_titlebar_and_apart(cx: &mut TestAppContext) {
    let long = "A very long caption ".repeat(40);
    let fixture = Fixture::with_page(cx, &long, Some("https://github.com/a/b/c.png"));
    fixture.open(cx);

    let caption = fixture.bounds(cx, "lightbox-caption");
    let browser = fixture.bounds(cx, "lightbox-open-browser");
    let controls = fixture.bounds(cx, "lightbox-zoom-controls");
    let image = fixture.bounds(cx, IMAGE);
    let titlebar = TITLEBAR_HEIGHT;
    for bounds in [caption, browser, image] {
        assert!(bounds.top() >= titlebar, "{bounds:?}");
    }
    assert!(caption.size.height < px(40.0), "one line: {caption:?}");
    assert!(caption.left() >= px(0.0) && caption.right() <= browser.left());
    assert!(image.top() >= caption.bottom());
    assert!(image.bottom() <= controls.top());

    // However far the image is zoomed, the viewport that clips it leaves the window buttons free.
    let viewport = fixture.bounds(cx, "lightbox-inspection-viewport");
    assert_eq!(viewport.top(), titlebar);
}

#[gpui_kit::test]
fn hovering_a_long_caption_shows_all_of_it(cx: &mut TestAppContext) {
    let long = "A very long caption ".repeat(20);
    let fixture = Fixture::with_page(cx, &long, None);
    fixture.open(cx);
    fixture.update(cx, |window, cx| window.hover("lightbox-caption-text", cx));
    fixture.settle(cx);
    fixture.settle(cx);

    let full = fixture.bounds(cx, "lightbox-caption-full");
    let line = fixture.bounds(cx, "lightbox-caption-text").size.height;
    assert!(full.size.height > line * 2.0, "wrapped: {full:?}");
    fixture.update(cx, |window, _| {
        let window = Bounds::new(Point::default(), window.viewport_size());
        assert_eq!(full.intersect(&window), full, "inside the window");
    });
}

#[gpui_kit::test]
fn the_image_grows_from_its_place_and_returns_to_it(cx: &mut TestAppContext) {
    let fixture = Fixture::new(cx);
    let in_page = fixture.bounds(cx, "page-image");

    fixture.click(cx, "page-image");
    fixture.frame(cx, 0);
    fixture.frame(cx, 16);
    assert_near(fixture.bounds(cx, IMAGE), in_page, FIRST_STEP);

    let mut width = fixture.bounds(cx, IMAGE).size.width;
    for _ in 0..4 {
        fixture.frame(cx, 30);
        let next = fixture.bounds(cx, IMAGE).size.width;
        assert!(
            next > width,
            "the image keeps growing: {next} after {width}"
        );
        width = next;
    }
    fixture.settle(cx);
    let resting = fixture.bounds(cx, IMAGE);
    assert_eq!(resting.size, OPENING_SIZE);

    fixture.click(cx, "lightbox-close");
    fixture.frame(cx, 0);
    assert_near(fixture.bounds(cx, IMAGE), resting, 1.0);
    let mut last = resting;
    for _ in 0..17 {
        fixture.frame(cx, 10);
        if !fixture.is_open(cx) {
            break;
        }
        last = fixture.bounds(cx, IMAGE);
    }
    assert_near(last, in_page, 8.0);
    fixture.settle(cx);
    assert!(!fixture.is_open(cx));
}

#[gpui_kit::test]
fn the_image_grows_from_where_scrolling_left_it(cx: &mut TestAppContext) {
    let fixture = Fixture::new(cx);
    // Enough frames for the page to be composited instead of laid out, and slow enough that it
    // does not coast on afterwards, as it does on Linux.
    for _ in 0..10 {
        fixture.update(cx, |window, cx| {
            window.scroll("page", ScrollDelta::Pixels(point(px(0.0), px(-8.0))), cx);
        });
        fixture.frame(cx, 100);
    }
    fixture.settle(cx);
    let offset = fixture.page.read_with(cx, |page, _| page.scroll.offset().y);
    assert!(offset < px(-50.0), "the page scrolled: {offset}");
    let expected = Bounds::new(
        point(px(40.0), px(200.0) + offset),
        size(px(255.0), px(70.0)),
    );

    let center = expected.center();
    fixture.drag(cx, center, center);
    fixture.frame(cx, 0);
    fixture.frame(cx, 16);
    assert_near(fixture.bounds(cx, IMAGE), expected, FIRST_STEP);

    fixture.settle(cx);
    fixture.update(cx, |window, cx| window.press("escape", cx));
    fixture.settle(cx);
    assert!(!fixture.is_open(cx));
    assert_eq!(
        fixture.page.read_with(cx, |page, _| page.scroll.offset().y),
        offset,
        "the page stays where it was"
    );
}

#[gpui_kit::test]
fn an_image_that_left_the_page_fades_in_place(cx: &mut TestAppContext) {
    for scrolled_away in [true, false] {
        let fixture = Fixture::new(cx);
        fixture.open(cx);
        let resting = fixture.bounds(cx, IMAGE);
        fixture.page.update(cx, |page, cx| {
            if scrolled_away {
                page.scroll.set_offset(point(px(0.0), px(-900.0)));
            } else {
                page.shows_image = false;
            }
            cx.notify();
        });
        fixture.frame(cx, 16);

        fixture.click(cx, "lightbox-close");
        fixture.frame(cx, 0);
        fixture.frame(cx, 60);
        fixture.frame(cx, 60);
        assert_near(fixture.bounds(cx, IMAGE), resting, 0.5);
        fixture.settle(cx);
        assert!(!fixture.is_open(cx));
    }
}

#[gpui_kit::test]
fn closing_while_opening_turns_back_at_once(cx: &mut TestAppContext) {
    let fixture = Fixture::new(cx);
    fixture.click(cx, "page-image");
    for _ in 0..4 {
        fixture.frame(cx, 15);
    }
    let halfway = fixture.bounds(cx, IMAGE).size.width;
    assert!(halfway < OPENING_SIZE.width);

    let beside = point(px(20.0), px(400.0));
    fixture.drag(cx, beside, beside);
    fixture.frame(cx, 0);
    fixture.frame(cx, 20);
    assert!(fixture.bounds(cx, IMAGE).size.width < halfway);
    fixture.settle(cx);
    assert!(!fixture.is_open(cx));
}

#[gpui_kit::test]
fn reduced_motion_opens_and_closes_without_movement(cx: &mut TestAppContext) {
    let fixture = Fixture::new(cx);
    cx.update(|cx| cx.set_reduce_motion(true));
    fixture.click(cx, "page-image");
    fixture.frame(cx, 0);
    assert_eq!(
        fixture.bounds(cx, IMAGE).size,
        OPENING_SIZE,
        "the first frame is the final one"
    );
    fixture.click(cx, "lightbox-close");
    fixture.frame(cx, 0);
    assert!(!fixture.is_open(cx));
}

#[gpui_kit::test]
fn a_click_beside_the_image_closes_but_a_drag_does_not(cx: &mut TestAppContext) {
    let fixture = Fixture::new(cx);
    fixture.open(cx);
    let image = fixture.bounds(cx, IMAGE);
    let beside = point(image.left() - px(60.0), image.center().y);

    for (from, to, gesture) in [
        (image.center(), image.center(), "a click on the image"),
        (image.center(), beside, "a drag that ends beside the image"),
        (
            beside,
            beside + point(px(30.0), px(0.0)),
            "a drag beside the image",
        ),
        (beside, image.center(), "a drag that ends on the image"),
    ] {
        fixture.drag(cx, from, to);
        fixture.settle(cx);
        assert!(fixture.is_open(cx), "{gesture} keeps the lightbox open");
    }

    fixture.drag(cx, beside, beside);
    fixture.settle(cx);
    assert!(!fixture.is_open(cx));
}

#[gpui_kit::test]
fn every_way_out_gives_the_focus_back(cx: &mut TestAppContext) {
    let fixture = Fixture::new(cx);
    type Leave = fn(&Fixture, &mut TestAppContext);
    let ways: [(&str, Leave); 3] = [
        ("escape", |fixture, cx| {
            fixture.update(cx, |window, cx| window.press("escape", cx));
        }),
        ("close button", |fixture, cx| {
            fixture.click(cx, "lightbox-close")
        }),
        ("background", |fixture, cx| {
            let corner = point(px(20.0), px(400.0));
            fixture.drag(cx, corner, corner);
        }),
    ];
    for (name, leave) in ways {
        let trigger = fixture.page.read_with(cx, |page, _| page.trigger.clone());
        fixture.update(cx, |window, cx| trigger.focus(window, cx));
        fixture.open(cx);
        fixture.update(cx, |window, _| assert!(!trigger.is_focused(window)));
        leave(&fixture, cx);
        fixture.settle(cx);
        assert!(!fixture.is_open(cx), "{name}");
        fixture.update(cx, |window, _| {
            assert!(trigger.is_focused(window), "{name}")
        });
    }
}

#[gpui_kit::test]
fn the_question_before_opening_a_browser_is_above_the_lightbox(cx: &mut TestAppContext) {
    // Only a host that Oxide does not list is asked about.
    let fixture = Fixture::with_page(cx, "Chart", Some("https://images.example.com/c.png"));
    fixture.open(cx);
    fixture.click(cx, "lightbox-open-browser");
    fixture.settle(cx);

    assert!(
        fixture.is_open(cx),
        "the lightbox stays behind the question"
    );
    // Just above its buttons is the question itself, beside the image in the lightbox below.
    let answer = fixture.bounds(cx, "ok");
    let question = point(answer.right(), answer.top() - px(4.0));
    fixture.drag(cx, question, question);
    fixture.settle(cx);
    assert!(
        fixture.is_open(cx),
        "a click on the question does not reach the lightbox"
    );

    // Nor does one on the page of the lightbox beside it.
    let close = fixture.bounds(cx, "lightbox-close").center();
    fixture.drag(cx, close, close);
    fixture.settle(cx);
    assert!(fixture.is_open(cx), "the question comes first");

    fixture.update(cx, |window, cx| window.press("escape", cx));
    fixture.settle(cx);
    assert!(
        fixture.is_open(cx),
        "Escape answers the question and keeps the lightbox"
    );
    fixture.click(cx, "lightbox-zoom-in");
    fixture.frame(cx, 0);
    fixture.update(cx, |window, _| {
        assert_eq!(
            window.find("lightbox-zoom-readout").label(),
            Some("125%"),
            "the lightbox takes the pointer again"
        );
    });
    fixture.update(cx, |window, cx| window.press("escape", cx));
    fixture.settle(cx);
    assert!(!fixture.is_open(cx));
}

#[gpui_kit::test]
fn a_notification_above_the_lightbox_takes_its_own_clicks(cx: &mut TestAppContext) {
    let fixture = Fixture::new(cx);
    fixture.open(cx);
    let clicks = Rc::new(Cell::new(0));
    let counted = Rc::clone(&clicks);
    fixture.update(cx, |window, cx| {
        let notification = Notification::new()
            .autohide(false)
            .content(|_, _, _| {
                div()
                    .id("notification-body")
                    .test_support()
                    .h(px(60.0))
                    .into_any_element()
            })
            .on_click(move |_, _, _| counted.set(counted.get() + 1));
        window.push_notification(notification, cx);
    });
    fixture.settle(cx);
    fixture.settle(cx);

    let body = fixture.bounds(cx, "notification-body").center();
    fixture.drag(cx, body, body);
    fixture.settle(cx);
    assert_eq!(clicks.get(), 1, "the notification gets the click");
    assert!(fixture.is_open(cx), "the lightbox below it does not");
}

#[gpui_kit::test]
fn the_first_click_counts_after_the_page_took_the_focus(cx: &mut TestAppContext) {
    let fixture = Fixture::new(cx);
    fixture.open(cx);
    let trigger = fixture.page.read_with(cx, |page, _| page.trigger.clone());
    fixture.update(cx, |window, cx| trigger.focus(window, cx));
    fixture.settle(cx);

    fixture.click(cx, "lightbox-close");
    fixture.settle(cx);
    assert!(!fixture.is_open(cx));
}

#[test]
fn a_fitted_image_is_centered_in_its_box() {
    let frame = Bounds::new(point(px(10.0), px(20.0)), size(px(200.0), px(200.0)));
    assert_eq!(
        fitted(frame, Some((100, 50))),
        Bounds::new(point(px(10.0), px(70.0)), size(px(200.0), px(100.0)))
    );
    assert_eq!(fitted(frame, None), frame);
    assert_eq!(fitted(frame, Some((0, 50))), frame);
}
