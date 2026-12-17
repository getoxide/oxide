//! Pixel-snapped geometric rendering for block elements, box drawing, and braille patterns.
//!
//! Font glyphs for these characters often leave sub-pixel seams between adjacent cells or misalign
//! across lines. Painting them as exact integer-snapped GPUI quads keeps TUI frames, progress bars,
//! and pixel art seamless.

use gpui_kit::{Bounds, Hsla, Pixels, point, px, size};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Arm {
    None,
    Light,
    Heavy,
    Double,
}

fn rect(x0: f32, y0: f32, x1: f32, y1: f32, color: Hsla) -> Option<(Bounds<Pixels>, Hsla)> {
    let w = x1 - x0;
    let h = y1 - y0;
    if w <= 0.0 || h <= 0.0 {
        return None;
    }
    Some((
        Bounds::new(point(px(x0), px(y0)), size(px(w), px(h))),
        color,
    ))
}

fn push_rect(
    out: &mut Vec<(Bounds<Pixels>, Hsla)>,
    x0: f32,
    y0: f32,
    x1: f32,
    y1: f32,
    color: Hsla,
) {
    if let Some(q) = rect(x0, y0, x1, y1, color) {
        out.push(q);
    }
}

/// Fast check for whether `ch` is rendered geometrically by [`custom_cell_quads`].
pub fn is_custom_cell_char(ch: char) -> bool {
    matches!(
        ch,
        '\u{2580}'..='\u{259F}'
            | '\u{2500}'..='\u{2570}'
            | '\u{2574}'..='\u{257F}'
            | '\u{2800}'..='\u{28FF}'
    )
}

/// Returns integer-snapped quads for block elements (`U+2580..=U+259F`), box drawing
/// (`U+2500..=U+257F` excluding diagonals), and braille patterns (`U+2800..=U+28FF`).
/// Returns `None` for any character that should be rendered as a normal font glyph.
pub fn custom_cell_quads(
    ch: char,
    bounds: Bounds<Pixels>,
    fg: Hsla,
) -> Option<Vec<(Bounds<Pixels>, Hsla)>> {
    let x0 = f32::from(bounds.origin.x).round();
    let y0 = f32::from(bounds.origin.y).round();
    let x1 = f32::from(bounds.origin.x + bounds.size.width).round();
    let y1 = f32::from(bounds.origin.y + bounds.size.height).round();
    let w = (x1 - x0).max(1.0);
    let h = (y1 - y0).max(1.0);

    match ch {
        '\u{2580}'..='\u{259F}' => Some(block_element_quads(ch, x0, y0, x1, y1, w, h, fg)),
        '\u{2571}'..='\u{2573}' => None, // Diagonals fall back to font glyphs.
        '\u{2500}'..='\u{257F}' => Some(box_drawing_quads(ch, x0, y0, x1, y1, w, h, fg)),
        '\u{2800}'..='\u{28FF}' => Some(braille_quads(ch, x0, y0, w, h, fg)),
        _ => None,
    }
}

#[allow(clippy::too_many_arguments)]
fn block_element_quads(
    ch: char,
    x0: f32,
    y0: f32,
    x1: f32,
    y1: f32,
    w: f32,
    h: f32,
    fg: Hsla,
) -> Vec<(Bounds<Pixels>, Hsla)> {
    let mut out = Vec::new();
    let xm = x0 + (w * 0.5).floor();
    let ym = y0 + (h * 0.5).floor();

    match ch {
        // Upper half
        '\u{2580}' => push_rect(&mut out, x0, y0, x1, ym, fg),
        // Lower 1/8 .. 7/8
        '\u{2581}'..='\u{2587}' => {
            let k = (ch as u32 - 0x2580) as f32;
            let top = (y1 - (h * k / 8.0).round().max(1.0)).max(y0);
            push_rect(&mut out, x0, top, x1, y1, fg);
        }
        // Full block
        '\u{2588}' => push_rect(&mut out, x0, y0, x1, y1, fg),
        // Left 7/8 .. 1/8
        '\u{2589}'..='\u{258F}' => {
            let k = (8 - (ch as u32 - 0x2588)) as f32;
            let right = (x0 + (w * k / 8.0).round().max(1.0)).min(x1);
            push_rect(&mut out, x0, y0, right, y1, fg);
        }
        // Right half
        '\u{2590}' => push_rect(&mut out, xm, y0, x1, y1, fg),
        // Shades
        '\u{2591}' => push_rect(&mut out, x0, y0, x1, y1, fg.opacity(0.25)),
        '\u{2592}' => push_rect(&mut out, x0, y0, x1, y1, fg.opacity(0.50)),
        '\u{2593}' => push_rect(&mut out, x0, y0, x1, y1, fg.opacity(0.75)),
        // Upper 1/8
        '\u{2594}' => {
            let bot = (y0 + (h / 8.0).round().max(1.0)).min(y1);
            push_rect(&mut out, x0, y0, x1, bot, fg);
        }
        // Right 1/8
        '\u{2595}' => {
            let left = (x1 - (w / 8.0).round().max(1.0)).max(x0);
            push_rect(&mut out, left, y0, x1, y1, fg);
        }
        // Quadrants
        '\u{2596}'..='\u{259F}' => {
            let (tl, tr, bl, br) = match ch {
                '\u{2596}' => (false, false, true, false),
                '\u{2597}' => (false, false, false, true),
                '\u{2598}' => (true, false, false, false),
                '\u{2599}' => (true, false, true, true),
                '\u{259A}' => (true, false, false, true),
                '\u{259B}' => (true, true, true, false),
                '\u{259C}' => (true, true, false, true),
                '\u{259D}' => (false, true, false, false),
                '\u{259E}' => (false, true, true, false),
                '\u{259F}' => (false, true, true, true),
                _ => (false, false, false, false),
            };
            if tl && tr {
                push_rect(&mut out, x0, y0, x1, ym, fg);
            } else {
                if tl {
                    push_rect(&mut out, x0, y0, xm, ym, fg);
                }
                if tr {
                    push_rect(&mut out, xm, y0, x1, ym, fg);
                }
            }
            if bl && br {
                push_rect(&mut out, x0, ym, x1, y1, fg);
            } else {
                if bl {
                    push_rect(&mut out, x0, ym, xm, y1, fg);
                }
                if br {
                    push_rect(&mut out, xm, ym, x1, y1, fg);
                }
            }
        }
        _ => {}
    }

    out
}

#[allow(clippy::too_many_arguments)]
fn box_drawing_quads(
    ch: char,
    x0: f32,
    y0: f32,
    x1: f32,
    y1: f32,
    w: f32,
    h: f32,
    fg: Hsla,
) -> Vec<(Bounds<Pixels>, Hsla)> {
    let mut out = Vec::new();
    let light = (h / 14.0).round().max(1.0);
    let heavy = (light * 2.0).max(2.0);
    let cx = x0 + ((w - light) * 0.5).floor();
    let cy = y0 + ((h - light) * 0.5).floor();

    // Dashed lines
    match ch {
        '\u{2504}' | '\u{2505}' | '\u{2508}' | '\u{2509}' | '\u{254C}' | '\u{254D}' => {
            let (dashes, thick) = match ch {
                '\u{2504}' => (3, light),
                '\u{2505}' => (3, heavy),
                '\u{2508}' => (4, light),
                '\u{2509}' => (4, heavy),
                '\u{254C}' => (2, light),
                _ => (2, heavy),
            };
            let y_top = y0 + ((h - thick) * 0.5).floor();
            let step = w / (dashes as f32);
            let dash_w = (step * 0.6).round().max(1.0);
            for i in 0..dashes {
                let dx0 = (x0 + (i as f32) * step).round();
                let dx1 = (dx0 + dash_w).min(x1);
                push_rect(&mut out, dx0, y_top, dx1, y_top + thick, fg);
            }
            return out;
        }
        '\u{2506}' | '\u{2507}' | '\u{250A}' | '\u{250B}' | '\u{254E}' | '\u{254F}' => {
            let (dashes, thick) = match ch {
                '\u{2506}' => (3, light),
                '\u{2507}' => (3, heavy),
                '\u{250A}' => (4, light),
                '\u{250B}' => (4, heavy),
                '\u{254E}' => (2, light),
                _ => (2, heavy),
            };
            let x_left = x0 + ((w - thick) * 0.5).floor();
            let step = h / (dashes as f32);
            let dash_h = (step * 0.6).round().max(1.0);
            for i in 0..dashes {
                let dy0 = (y0 + (i as f32) * step).round();
                let dy1 = (dy0 + dash_h).min(y1);
                push_rect(&mut out, x_left, dy0, x_left + thick, dy1, fg);
            }
            return out;
        }
        // Rounded corners: crisp stepped bevel so arms connect seamlessly to ─ and │.
        '\u{256D}' => {
            // ╭ (right + down)
            let inset = light;
            push_rect(&mut out, cx + inset, cy, x1, cy + light, fg);
            push_rect(&mut out, cx, cy + inset, cx + light, y1, fg);
            return out;
        }
        '\u{256E}' => {
            // ╮ (left + down)
            let inset = light;
            push_rect(&mut out, x0, cy, cx + light - inset, cy + light, fg);
            push_rect(&mut out, cx, cy + inset, cx + light, y1, fg);
            return out;
        }
        '\u{256F}' => {
            // ╯ (left + up)
            let inset = light;
            push_rect(&mut out, x0, cy, cx + light - inset, cy + light, fg);
            push_rect(&mut out, cx, y0, cx + light, cy + light - inset, fg);
            return out;
        }
        '\u{2570}' => {
            // ╰ (right + up)
            let inset = light;
            push_rect(&mut out, cx + inset, cy, x1, cy + light, fg);
            push_rect(&mut out, cx, y0, cx + light, cy + light - inset, fg);
            return out;
        }
        _ => {}
    }

    let (left, right, up, down) = box_arms(ch);
    let d_off = (light * 1.5).round().max(1.0);

    let h_span = |arm: Arm| -> (f32, f32) {
        match arm {
            Arm::Light => (cy, cy + light),
            Arm::Heavy => {
                let top = y0 + ((h - heavy) * 0.5).floor();
                (top, top + heavy)
            }
            Arm::Double | Arm::None => (cy, cy + light),
        }
    };
    let v_span = |arm: Arm| -> (f32, f32) {
        match arm {
            Arm::Light => (cx, cx + light),
            Arm::Heavy => {
                let l = x0 + ((w - heavy) * 0.5).floor();
                (l, l + heavy)
            }
            Arm::Double | Arm::None => (cx, cx + light),
        }
    };

    // Center bounding box across all active arms so single/heavy corners meet with zero gap.
    let mut mid_x0 = cx;
    let mut mid_x1 = cx + light;
    let mut mid_y0 = cy;
    let mut mid_y1 = cy + light;
    for arm in [left, right] {
        if matches!(arm, Arm::Light | Arm::Heavy) {
            let (ay0, ay1) = h_span(arm);
            mid_y0 = mid_y0.min(ay0);
            mid_y1 = mid_y1.max(ay1);
        } else if arm == Arm::Double {
            mid_y0 = mid_y0.min(cy - d_off);
            mid_y1 = mid_y1.max(cy + d_off + light);
        }
    }
    for arm in [up, down] {
        if matches!(arm, Arm::Light | Arm::Heavy) {
            let (ax0, ax1) = v_span(arm);
            mid_x0 = mid_x0.min(ax0);
            mid_x1 = mid_x1.max(ax1);
        } else if arm == Arm::Double {
            mid_x0 = mid_x0.min(cx - d_off);
            mid_x1 = mid_x1.max(cx + d_off + light);
        }
    }

    let skip_h = left == right
        && matches!(left, Arm::Light | Arm::Heavy)
        && up != Arm::Double
        && down != Arm::Double;
    if skip_h {
        let (ay0, ay1) = h_span(left);
        push_rect(&mut out, x0, ay0, x1, ay1, fg);
    }
    let skip_v = up == down
        && matches!(up, Arm::Light | Arm::Heavy)
        && left != Arm::Double
        && right != Arm::Double;
    if skip_v {
        let (ax0, ax1) = v_span(up);
        push_rect(&mut out, ax0, y0, ax1, y1, fg);
    }

    // Left arm
    if !skip_h {
        match left {
            Arm::None => {}
            Arm::Light | Arm::Heavy => {
                let (ay0, ay1) = h_span(left);
                let end_x = if right == Arm::None && up != Arm::Double && down != Arm::Double {
                    mid_x1
                } else {
                    mid_x0
                };
                push_rect(&mut out, x0, ay0, end_x.max(cx + light), ay1, fg);
            }
            Arm::Double => {
                let top_y = cy - d_off;
                let bot_y = cy + d_off;
                let top_end = if (up == Arm::Double && down != Arm::Double)
                    || (up == Arm::None && down == Arm::Double)
                {
                    cx + d_off + light
                } else if up == Arm::Double && down == Arm::Double {
                    cx - d_off + light
                } else {
                    mid_x0 + light
                };
                let bot_end = if (down == Arm::Double && up != Arm::Double)
                    || (down == Arm::None && up == Arm::Double)
                {
                    cx + d_off + light
                } else if up == Arm::Double && down == Arm::Double {
                    cx - d_off + light
                } else {
                    mid_x0 + light
                };
                push_rect(&mut out, x0, top_y, top_end, top_y + light, fg);
                push_rect(&mut out, x0, bot_y, bot_end, bot_y + light, fg);
            }
        }

        // Right arm
        match right {
            Arm::None => {}
            Arm::Light | Arm::Heavy => {
                let (ay0, ay1) = h_span(right);
                let start_x = if left == Arm::None && up != Arm::Double && down != Arm::Double {
                    mid_x0
                } else {
                    cx
                };
                push_rect(&mut out, start_x, ay0, x1, ay1, fg);
            }
            Arm::Double => {
                let top_y = cy - d_off;
                let bot_y = cy + d_off;
                let top_start = if (up == Arm::Double && down != Arm::Double)
                    || (up == Arm::None && down == Arm::Double)
                {
                    cx - d_off
                } else if up == Arm::Double && down == Arm::Double {
                    cx + d_off
                } else {
                    cx
                };
                let bot_start = if (down == Arm::Double && up != Arm::Double)
                    || (down == Arm::None && up == Arm::Double)
                {
                    cx - d_off
                } else if up == Arm::Double && down == Arm::Double {
                    cx + d_off
                } else {
                    cx
                };
                push_rect(&mut out, top_start, top_y, x1, top_y + light, fg);
                push_rect(&mut out, bot_start, bot_y, x1, bot_y + light, fg);
            }
        }
    }

    // Up arm
    if !skip_v {
        match up {
            Arm::None => {}
            Arm::Light | Arm::Heavy => {
                let (ax0, ax1) = v_span(up);
                let end_y = if down == Arm::None && left != Arm::Double && right != Arm::Double {
                    mid_y1
                } else {
                    cy + light
                };
                push_rect(&mut out, ax0, y0, ax1, end_y, fg);
            }
            Arm::Double => {
                let left_x = cx - d_off;
                let right_x = cx + d_off;
                let left_end = if (left == Arm::Double && right != Arm::Double)
                    || (left == Arm::None && right == Arm::Double)
                {
                    cy + d_off + light
                } else if left == Arm::Double && right == Arm::Double {
                    cy - d_off + light
                } else {
                    cy + light
                };
                let right_end = if (right == Arm::Double && left != Arm::Double)
                    || (right == Arm::None && left == Arm::Double)
                {
                    cy + d_off + light
                } else if left == Arm::Double && right == Arm::Double {
                    cy - d_off + light
                } else {
                    cy + light
                };
                push_rect(&mut out, left_x, y0, left_x + light, left_end, fg);
                push_rect(&mut out, right_x, y0, right_x + light, right_end, fg);
            }
        }

        // Down arm
        match down {
            Arm::None => {}
            Arm::Light | Arm::Heavy => {
                let (ax0, ax1) = v_span(down);
                let start_y = if up == Arm::None && left != Arm::Double && right != Arm::Double {
                    mid_y0
                } else {
                    cy
                };
                push_rect(&mut out, ax0, start_y, ax1, y1, fg);
            }
            Arm::Double => {
                let left_x = cx - d_off;
                let right_x = cx + d_off;
                let left_start = if (left == Arm::Double && right != Arm::Double)
                    || (left == Arm::None && right == Arm::Double)
                {
                    cy - d_off
                } else if left == Arm::Double && right == Arm::Double {
                    cy + d_off
                } else {
                    cy
                };
                let right_start = if (right == Arm::Double && left != Arm::Double)
                    || (right == Arm::None && left == Arm::Double)
                {
                    cy - d_off
                } else if left == Arm::Double && right == Arm::Double {
                    cy + d_off
                } else {
                    cy
                };
                push_rect(&mut out, left_x, left_start, left_x + light, y1, fg);
                push_rect(&mut out, right_x, right_start, right_x + light, y1, fg);
            }
        }
    }

    out
}

fn box_arms(ch: char) -> (Arm, Arm, Arm, Arm) {
    use Arm::{Double as D, Heavy as H, Light as L, None as N};
    match ch {
        '\u{2500}' => (L, L, N, N), // ─
        '\u{2501}' => (H, H, N, N), // ━
        '\u{2502}' => (N, N, L, L), // │
        '\u{2503}' => (N, N, H, H), // ┃
        '\u{250C}' => (N, L, N, L), // ┌
        '\u{250D}' => (N, H, N, L), // ┍
        '\u{250E}' => (N, L, N, H), // ┎
        '\u{250F}' => (N, H, N, H), // ┏
        '\u{2510}' => (L, N, N, L), // ┐
        '\u{2511}' => (H, N, N, L), // ┑
        '\u{2512}' => (L, N, N, H), // ┒
        '\u{2513}' => (H, N, N, H), // ┓
        '\u{2514}' => (N, L, L, N), // └
        '\u{2515}' => (N, H, L, N), // ┕
        '\u{2516}' => (N, L, H, N), // ┖
        '\u{2517}' => (N, H, H, N), // ┗
        '\u{2518}' => (L, N, L, N), // ┘
        '\u{2519}' => (H, N, L, N), // ┙
        '\u{251A}' => (L, N, H, N), // ┚
        '\u{251B}' => (H, N, H, N), // ┛
        '\u{251C}' => (N, L, L, L), // ├
        '\u{251D}' => (N, H, L, L), // ┝
        '\u{251E}' => (N, L, H, L), // ┞
        '\u{251F}' => (N, L, L, H), // ┟
        '\u{2520}' => (N, L, H, H), // ┠
        '\u{2521}' => (N, H, H, L), // ┡
        '\u{2522}' => (N, H, L, H), // ┢
        '\u{2523}' => (N, H, H, H), // ┣
        '\u{2524}' => (L, N, L, L), // ┤
        '\u{2525}' => (H, N, L, L), // ┥
        '\u{2526}' => (L, N, H, L), // ┦
        '\u{2527}' => (L, N, L, H), // ┧
        '\u{2528}' => (L, N, H, H), // ┨
        '\u{2529}' => (H, N, H, L), // ┩
        '\u{252A}' => (H, N, L, H), // ┪
        '\u{252B}' => (H, N, H, H), // ┫
        '\u{252C}' => (L, L, N, L), // ┬
        '\u{252D}' => (H, L, N, L), // ┭
        '\u{252E}' => (L, H, N, L), // ┮
        '\u{252F}' => (H, H, N, L), // ┯
        '\u{2530}' => (L, L, N, H), // ┰
        '\u{2531}' => (H, L, N, H), // ┱
        '\u{2532}' => (L, H, N, H), // ┲
        '\u{2533}' => (H, H, N, H), // ┳
        '\u{2534}' => (L, L, L, N), // ┴
        '\u{2535}' => (H, L, L, N), // ┵
        '\u{2536}' => (L, H, L, N), // ┶
        '\u{2537}' => (H, H, L, N), // ┷
        '\u{2538}' => (L, L, H, N), // ┸
        '\u{2539}' => (H, L, H, N), // ┹
        '\u{253A}' => (L, H, H, N), // ┺
        '\u{253B}' => (H, H, H, N), // ┻
        '\u{253C}' => (L, L, L, L), // ┼
        '\u{253D}' => (H, L, L, L), // ┽
        '\u{253E}' => (L, H, L, L), // ┾
        '\u{253F}' => (H, H, L, L), // ┿
        '\u{2540}' => (L, L, H, L), // ╀
        '\u{2541}' => (L, L, L, H), // ╁
        '\u{2542}' => (L, L, H, H), // ╂
        '\u{2543}' => (H, L, H, L), // ╃
        '\u{2544}' => (L, H, H, L), // ╄
        '\u{2545}' => (H, L, L, H), // ╅
        '\u{2546}' => (L, H, L, H), // ╆
        '\u{2547}' => (H, H, H, L), // ╇
        '\u{2548}' => (H, H, L, H), // ╈
        '\u{2549}' => (H, L, H, H), // ╉
        '\u{254A}' => (L, H, H, H), // ╊
        '\u{254B}' => (H, H, H, H), // ╋
        '\u{2550}' => (D, D, N, N), // ═
        '\u{2551}' => (N, N, D, D), // ║
        '\u{2552}' => (N, D, N, L), // ╒
        '\u{2553}' => (N, L, N, D), // ╓
        '\u{2554}' => (N, D, N, D), // ╔
        '\u{2555}' => (D, N, N, L), // ╕
        '\u{2556}' => (L, N, N, D), // ╖
        '\u{2557}' => (D, N, N, D), // ╗
        '\u{2558}' => (N, D, L, N), // ╘
        '\u{2559}' => (N, L, D, N), // ╙
        '\u{255A}' => (N, D, D, N), // ╚
        '\u{255B}' => (D, N, L, N), // ╛
        '\u{255C}' => (L, N, D, N), // ╜
        '\u{255D}' => (D, N, D, N), // ╝
        '\u{255E}' => (N, D, L, L), // ╞
        '\u{255F}' => (N, L, D, D), // ╟
        '\u{2560}' => (N, D, D, D), // ╠
        '\u{2561}' => (D, N, L, L), // ╡
        '\u{2562}' => (L, N, D, D), // ╢
        '\u{2563}' => (D, N, D, D), // ╣
        '\u{2564}' => (D, D, N, L), // ╤
        '\u{2565}' => (L, L, N, D), // ╥
        '\u{2566}' => (D, D, N, D), // ╦
        '\u{2567}' => (D, D, L, N), // ╧
        '\u{2568}' => (L, L, D, N), // ╨
        '\u{2569}' => (D, D, D, N), // ╩
        '\u{256A}' => (D, D, L, L), // ╪
        '\u{256B}' => (L, L, D, D), // ╫
        '\u{256C}' => (D, D, D, D), // ╬
        '\u{2574}' => (L, N, N, N), // ╴
        '\u{2575}' => (N, N, L, N), // ╵
        '\u{2576}' => (N, L, N, N), // ╶
        '\u{2577}' => (N, N, N, L), // ╷
        '\u{2578}' => (H, N, N, N), // ╸
        '\u{2579}' => (N, N, H, N), // ╹
        '\u{257A}' => (N, H, N, N), // ╺
        '\u{257B}' => (N, N, N, H), // ╻
        '\u{257C}' => (L, H, N, N), // ╼
        '\u{257D}' => (N, N, L, H), // ╽
        '\u{257E}' => (H, L, N, N), // ╾
        '\u{257F}' => (N, N, H, L), // ╿
        _ => (N, N, N, N),
    }
}

fn braille_quads(
    ch: char,
    x0: f32,
    y0: f32,
    w: f32,
    h: f32,
    fg: Hsla,
) -> Vec<(Bounds<Pixels>, Hsla)> {
    let bits = (ch as u32).saturating_sub(0x2800);
    if bits == 0 {
        return Vec::new();
    }
    let mut out = Vec::new();
    let dot_w = (w * 0.35).round().max(1.0);
    let dot_h = (h * 0.16).round().max(1.0);
    let col_centers = [x0 + (w * 0.25).round(), x0 + (w * 0.75).round()];
    let row_centers = [
        y0 + (h * 0.125).round(),
        y0 + (h * 0.375).round(),
        y0 + (h * 0.625).round(),
        y0 + (h * 0.875).round(),
    ];
    let map: [(u32, usize, usize); 8] = [
        (0, 0, 0),
        (1, 0, 1),
        (2, 0, 2),
        (6, 0, 3),
        (3, 1, 0),
        (4, 1, 1),
        (5, 1, 2),
        (7, 1, 3),
    ];
    for (bit, col, row) in map {
        if bits & (1 << bit) != 0 {
            let dx0 = (col_centers[col] - dot_w * 0.5).floor();
            let dy0 = (row_centers[row] - dot_h * 0.5).floor();
            push_rect(&mut out, dx0, dy0, dx0 + dot_w, dy0 + dot_h, fg);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_bounds() -> Bounds<Pixels> {
        Bounds::new(point(px(10.), px(20.)), size(px(8.), px(16.)))
    }

    fn white() -> Hsla {
        gpui_kit::rgb(0xFFFFFF).into()
    }

    #[test]
    fn full_and_half_blocks_fill_exact_snapped_bounds() {
        let b = test_bounds();
        let full = custom_cell_quads('█', b, white()).expect("full block");
        assert_eq!(full.len(), 1);
        assert_eq!(full[0].0, b);

        let top = custom_cell_quads('▀', b, white()).expect("upper half");
        assert_eq!(top.len(), 1);
        assert_eq!(
            top[0].0,
            Bounds::new(point(px(10.), px(20.)), size(px(8.), px(8.)))
        );

        let right = custom_cell_quads('▐', b, white()).expect("right half");
        assert_eq!(right.len(), 1);
        assert_eq!(
            right[0].0,
            Bounds::new(point(px(14.), px(20.)), size(px(4.), px(16.)))
        );
    }

    #[test]
    fn box_drawing_arms_touch_cell_edges_without_gaps() {
        let b = test_bounds();
        let h = custom_cell_quads('─', b, white()).expect("horizontal");
        assert!(!h.is_empty());
        assert_eq!(h[0].0.origin.x, px(10.));
        assert_eq!(h[0].0.origin.x + h[0].0.size.width, px(18.));

        let v = custom_cell_quads('│', b, white()).expect("vertical");
        assert!(!v.is_empty());
        assert_eq!(v[0].0.origin.y, px(20.));
        assert_eq!(v[0].0.origin.y + v[0].0.size.height, px(36.));

        let corner = custom_cell_quads('╔', b, white()).expect("double corner");
        assert!(corner.len() >= 2);
    }

    #[test]
    fn braille_and_non_geometric_chars() {
        let b = test_bounds();
        assert_eq!(
            custom_cell_quads('\u{2800}', b, white())
                .expect("blank braille")
                .len(),
            0
        );
        assert_eq!(
            custom_cell_quads('⣿', b, white())
                .expect("full braille")
                .len(),
            8
        );
        assert!(custom_cell_quads('A', b, white()).is_none());
        assert!(custom_cell_quads('╱', b, white()).is_none());
    }
}
