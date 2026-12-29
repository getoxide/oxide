//! Pure-Rust Mermaid-to-SVG rendering, theme projection, and source/theme-keyed caching.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};

use gpui_kit::{Hsla, Rgba};
use mermaid_rs_renderer::ir::{DiagramKind, Graph};
use mermaid_rs_renderer::{
    EdgeLayout, Layout, LayoutConfig, ParseError, Theme, compute_layout, parse_mermaid_strict,
    render_svg,
};
use oxide_core::LockExt as _;

use oxide_ui::theme::OxidePalette;

use super::preview::MARKDOWN_BODY_FONT_SIZE;

const MERMAID_CACHE_CAPACITY: usize = 64;

/// The size of box labels in the SVG. The renderer measures labels at 16 pixels or more, so a
/// smaller font only leaves empty space in every box.
const LABEL_FONT_SIZE: f32 = 16.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum MermaidThemeVariant {
    Dark,
    Light,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct MermaidCacheKey {
    pub(crate) source_hash: u64,
    pub(crate) theme: MermaidThemeVariant,
}

pub(crate) fn cache_key(source: &str, palette: OxidePalette) -> MermaidCacheKey {
    // FNV-1a is deterministic within and across processes; cache lookups also compare the source
    // so a hash collision cannot return another diagram's cached SVG.
    let mut source_hash = 0xcbf29ce484222325_u64;
    for byte in source.as_bytes() {
        source_hash ^= u64::from(*byte);
        source_hash = source_hash.wrapping_mul(0x100000001b3);
    }
    MermaidCacheKey {
        source_hash,
        theme: if palette.is_dark {
            MermaidThemeVariant::Dark
        } else {
            MermaidThemeVariant::Light
        },
    }
}

#[derive(Clone)]
struct CachedMermaid {
    source: Arc<str>,
    rendered: MermaidSvg,
    last_used: u64,
}

struct MermaidCache {
    entries: HashMap<MermaidCacheKey, CachedMermaid>,
    capacity: usize,
    clock: u64,
}

impl MermaidCache {
    fn new(capacity: usize) -> Self {
        Self {
            entries: HashMap::new(),
            capacity,
            clock: 0,
        }
    }

    fn tick(&mut self) -> u64 {
        self.clock = self.clock.wrapping_add(1);
        self.clock
    }

    fn get(&mut self, source: &str, key: MermaidCacheKey) -> Option<MermaidSvg> {
        if !self
            .entries
            .get(&key)
            .is_some_and(|entry| entry.source.as_ref() == source)
        {
            return None;
        }
        let tick = self.tick();
        let entry = self.entries.get_mut(&key)?;
        entry.last_used = tick;
        Some(entry.rendered.clone())
    }

    fn insert(&mut self, source: &str, key: MermaidCacheKey, rendered: MermaidSvg) {
        if self.capacity == 0 {
            return;
        }
        let tick = self.tick();
        if !self.entries.contains_key(&key)
            && self.entries.len() >= self.capacity
            && let Some(lru_key) = self
                .entries
                .iter()
                .min_by_key(|(_, entry)| entry.last_used)
                .map(|(key, _)| *key)
        {
            self.entries.remove(&lru_key);
        }
        self.entries.insert(
            key,
            CachedMermaid {
                source: Arc::from(source),
                rendered,
                last_used: tick,
            },
        );
    }
}

fn css_color(color: Hsla) -> String {
    let color = Rgba::from(color);
    let channel = |value: f32| (value.clamp(0.0, 1.0) * 255.0).round() as u8;
    format!(
        "#{:02x}{:02x}{:02x}",
        channel(color.r),
        channel(color.g),
        channel(color.b)
    )
}

fn renderer_theme(palette: OxidePalette) -> Theme {
    let background = css_color(palette.background);
    let surface = css_color(palette.surface);
    let elevated = css_color(palette.elevated);
    let text = css_color(palette.text);
    let text_muted = css_color(palette.text_muted);
    let border = css_color(palette.element_border);
    let mut theme = Theme::modern();
    theme.font_family = "Inter, sans-serif".to_string();
    theme.font_size = LABEL_FONT_SIZE;
    theme.primary_color = surface.clone();
    theme.primary_text_color = text.clone();
    theme.primary_border_color = border.clone();
    theme.line_color = text_muted.clone();
    theme.secondary_color = elevated.clone();
    theme.tertiary_color = surface.clone();
    theme.edge_label_background = background.clone();
    theme.cluster_background = surface.clone();
    theme.cluster_border = border.clone();
    theme.background = background;
    theme.sequence_actor_fill = surface;
    theme.sequence_actor_border = border.clone();
    theme.sequence_actor_line = text_muted;
    theme.sequence_note_fill = elevated.clone();
    theme.sequence_note_border = border.clone();
    theme.sequence_activation_fill = elevated;
    theme.sequence_activation_border = border;
    theme.text_color = text.clone();
    theme.pie_title_text_color = text.clone();
    theme.pie_section_text_color = text.clone();
    theme.pie_legend_text_color = text;
    theme.pie_stroke_color = css_color(palette.border);
    theme.pie_outer_stroke_color = css_color(palette.border);
    theme
}

/// Keeps boxes and arrows compact, so that a diagram as wide as the reading column has readable
/// labels.
fn layout_config(graph: &Graph) -> LayoutConfig {
    let mut config = LayoutConfig {
        // Fixed character widths give every machine the same layout, whatever fonts it has.
        fast_text_metrics: true,
        node_spacing: 40.0,
        node_padding_x: 12.0,
        node_padding_y: 12.0,
        ..LayoutConfig::default()
    };
    // Labels on arrows need the default distance between boxes, or the boxes cover them.
    let has_arrow_labels = graph
        .edges
        .iter()
        .any(|edge| edge.label.is_some() || edge.start_label.is_some() || edge.end_label.is_some());
    if graph.kind == DiagramKind::Flowchart && !has_arrow_labels {
        config.rank_spacing = 30.0;
    }
    config
}

fn lay_out(graph: &Graph, theme: &Theme, config: &LayoutConfig) -> Layout {
    let mut layout = compute_layout(graph, theme, config);
    if matches!(graph.kind, DiagramKind::Flowchart | DiagramKind::State) {
        separate_arrow_labels(&mut layout);
    }
    layout
}

/// A box or a label in the coordinates of the layout.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Area {
    x: f32,
    y: f32,
    width: f32,
    height: f32,
}

impl Area {
    fn centred(centre: (f32, f32), width: f32, height: f32) -> Self {
        Self {
            x: centre.0 - width / 2.0,
            y: centre.1 - height / 2.0,
            width,
            height,
        }
    }

    fn of_label(edge: &EdgeLayout) -> Option<Self> {
        let label = edge.label.as_ref()?;
        Some(Self::centred(edge.label_anchor?, label.width, label.height))
    }

    fn centre(self) -> (f32, f32) {
        (self.x + self.width / 2.0, self.y + self.height / 2.0)
    }

    fn overlap(self, other: Self) -> f32 {
        let width = (self.x + self.width).min(other.x + other.width) - self.x.max(other.x);
        let height = (self.y + self.height).min(other.y + other.height) - self.y.max(other.y);
        width.max(0.0) * height.max(0.0)
    }
}

/// What arrow labels must not cover: the boxes, the titles of groups and the labels at the ends
/// of arrows.
fn obstacles(layout: &Layout) -> Vec<Area> {
    let boxes = layout
        .nodes
        .values()
        .filter(|node| !node.hidden && node.anchor_subgraph.is_none())
        .map(|node| Area {
            x: node.x,
            y: node.y,
            width: node.width,
            height: node.height,
        });
    // The renderer centres the title of a flowchart group and puts that of a state on the left,
    // so the whole line of the title is kept free.
    let titles = layout
        .subgraphs
        .iter()
        .filter(|group| !group.label.trim().is_empty())
        .map(|group| Area {
            x: group.x,
            y: group.y,
            width: group.width,
            height: group.label_block.height + 12.0,
        });
    let ends = layout.edges.iter().flat_map(|edge| {
        [
            (&edge.start_label, edge.start_label_anchor),
            (&edge.end_label, edge.end_label_anchor),
        ]
        .into_iter()
        .filter_map(|(label, anchor)| {
            let label = label.as_ref()?;
            Some(Area::centred(anchor?, label.width, label.height))
        })
    });
    boxes.chain(titles).chain(ends).collect()
}

/// Moves the arrow labels that cover a box or another label along their own arrow, or beside it.
/// The renderer leaves such labels in state diagrams with many arrows between the same states.
fn separate_arrow_labels(layout: &mut Layout) {
    const PASSES: usize = 4;
    const STEP: f32 = 6.0;
    const GAP: f32 = 2.0;
    /// Distances from the arrow, in label widths and heights.
    const ASIDE: [f32; 9] = [0.0, -0.5, 0.5, -0.75, 0.75, -1.0, 1.0, -1.5, 1.5];
    const ABOVE_OR_BELOW: [f32; 7] = [0.0, -0.5, 0.5, -1.0, 1.0, -1.5, 1.5];

    let obstacles = obstacles(layout);
    let mut labels: Vec<Option<Area>> = layout.edges.iter().map(Area::of_label).collect();
    let original = labels.clone();
    for _ in 0..PASSES {
        let mut moved = false;
        for ix in 0..labels.len() {
            let Some(current) = labels[ix] else {
                continue;
            };
            let covered = |area: Area| {
                let area = Area::centred(
                    area.centre(),
                    area.width + 2.0 * GAP,
                    area.height + 2.0 * GAP,
                );
                let others = labels.iter().enumerate().filter(|(other, _)| *other != ix);
                let others = others.filter_map(|(_, label)| *label);
                obstacles
                    .iter()
                    .copied()
                    .chain(others)
                    .map(|other| area.overlap(other))
                    .sum::<f32>()
            };
            let covered_now = covered(current);
            if covered_now == 0.0 {
                continue;
            }
            let mut best = (covered_now, current);
            'arrow: for ends in layout.edges[ix].points.windows(2) {
                let (from, to) = (ends[0], ends[1]);
                let steps = ((to.0 - from.0).hypot(to.1 - from.1) / STEP)
                    .ceil()
                    .max(1.0);
                for step in 0..=steps as usize {
                    let along = step as f32 / steps;
                    let x = from.0 + (to.0 - from.0) * along;
                    let y = from.1 + (to.1 - from.1) * along;
                    for aside in ASIDE {
                        for above_or_below in ABOVE_OR_BELOW {
                            let dx = aside * (current.width + 3.0 * GAP);
                            let dy = above_or_below * (current.height + 3.0 * GAP);
                            let area =
                                Area::centred((x + dx, y + dy), current.width, current.height);
                            if area.x < GAP || area.y < GAP {
                                continue;
                            }
                            // Of two free places, the one closer to the arrow is clearer.
                            let distance = (dx.abs() + dy.abs()) * 0.01;
                            if distance >= best.0 {
                                continue;
                            }
                            let cost = covered(area) + distance;
                            if cost < best.0 {
                                best = (cost, area);
                            }
                            if best.0 == 0.0 {
                                break 'arrow;
                            }
                        }
                    }
                }
            }
            if best.1 != current {
                labels[ix] = Some(best.1);
                moved = true;
            }
        }
        if !moved {
            break;
        }
    }
    for ((edge, label), original) in layout.edges.iter_mut().zip(labels).zip(original) {
        let Some(label) = label.filter(|_| label != original) else {
            continue;
        };
        edge.label_anchor = Some(label.centre());
        layout.width = layout.width.max(label.x + label.width + GAP);
        layout.height = layout.height.max(label.y + label.height + GAP);
    }
}

#[derive(Debug, Clone)]
pub(crate) struct MermaidSvg {
    pub(crate) svg: Arc<str>,
    pub(crate) natural_size: Option<(u32, u32)>,
}

impl MermaidSvg {
    /// The widest the diagram is drawn inside a Markdown document: the width at which its labels
    /// are as large as the body text.
    pub(crate) fn inline_width(&self) -> Option<f32> {
        let (width, _) = self.natural_size?;
        Some(width as f32 * MARKDOWN_BODY_FONT_SIZE / LABEL_FONT_SIZE)
    }
}

fn validate_balanced_delimiters(source: &str) -> Result<(), String> {
    let is_flowchart = source
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty() && !line.starts_with("%%"))
        .and_then(|line| line.split_whitespace().next())
        .is_some_and(|keyword| matches!(keyword, "flowchart" | "graph"));
    if !is_flowchart {
        return Ok(());
    }
    let mut stack = Vec::new();
    let mut quoted = false;
    let mut escaped = false;
    for (line_ix, line) in source.lines().enumerate() {
        let trimmed = line.trim_start();
        if trimmed.starts_with("%%") && !trimmed.starts_with("%%{") {
            continue;
        }
        for character in line.chars() {
            if escaped {
                escaped = false;
                continue;
            }
            if character == '\\' && quoted {
                escaped = true;
                continue;
            }
            if character == '"' {
                quoted = !quoted;
                continue;
            }
            if quoted {
                continue;
            }
            match character {
                '(' | '[' | '{' => stack.push((character, line_ix + 1)),
                ')' | ']' | '}' => {
                    let expected = match character {
                        ')' => '(',
                        ']' => '[',
                        _ => '{',
                    };
                    if stack.pop().is_none_or(|(open, _)| open != expected) {
                        return Err(format!(
                            "Mermaid syntax is unbalanced at line {}: unexpected `{character}`.",
                            line_ix + 1
                        ));
                    }
                }
                _ => {}
            }
        }
    }
    if let Some((open, line)) = stack.last() {
        return Err(format!(
            "Mermaid syntax is incomplete: `{open}` opened at line {line} is not closed."
        ));
    }
    Ok(())
}

fn render_uncached(source: &str, palette: OxidePalette) -> Result<MermaidSvg, String> {
    validate_balanced_delimiters(source)?;
    let render = || {
        let graph = parse_mermaid_strict(source)?.graph;
        let theme = renderer_theme(palette);
        let config = layout_config(&graph);
        let layout = lay_out(&graph, &theme, &config);
        Ok::<_, ParseError>(render_svg(&layout, &theme, &config))
    };
    let svg = match std::panic::catch_unwind(render) {
        Ok(Ok(svg)) => svg,
        Ok(Err(error)) => return Err(error.to_string()),
        Err(_) => {
            return Err(
                "The Mermaid renderer could not lay out this diagram. Check the source syntax."
                    .to_string(),
            );
        }
    };
    let natural_size = super::preview::svg_dimensions(&svg)?;
    Ok(MermaidSvg {
        svg: Arc::from(svg),
        natural_size,
    })
}

pub(crate) fn render_cached(source: &str, palette: OxidePalette) -> Result<MermaidSvg, String> {
    let key = cache_key(source, palette);
    static CACHE: OnceLock<Mutex<MermaidCache>> = OnceLock::new();
    let cache = CACHE.get_or_init(|| Mutex::new(MermaidCache::new(MERMAID_CACHE_CAPACITY)));
    if let Some(rendered) = cache.lock_recover().get(source, key) {
        return Ok(rendered);
    }
    let rendered = render_uncached(source, palette)?;
    cache.lock_recover().insert(source, key, rendered.clone());
    Ok(rendered)
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use gpui_kit::{SvgRenderer, SvgTextFont};
    use mermaid_rs_renderer::ir::NodeShape;
    use mermaid_rs_renderer::{compute_layout, parse_mermaid_strict};
    use oxide_ui::assets::OxideAssets;

    use super::{
        Area, LABEL_FONT_SIZE, MermaidCache, MermaidSvg, MermaidThemeVariant, cache_key, lay_out,
        layout_config, obstacles, render_cached, renderer_theme,
    };
    use crate::preview::MARKDOWN_BODY_FONT_SIZE as BODY_FONT_SIZE;
    use oxide_ui::theme::OxidePalette;

    fn mermaid_fences(document: &str) -> Vec<&str> {
        let mut diagrams = Vec::new();
        let mut remainder = document;
        while let Some(start) = remainder.find("```mermaid") {
            let after_tag = &remainder[start + "```mermaid".len()..];
            let Some(after_newline) = after_tag
                .strip_prefix("\r\n")
                .or_else(|| after_tag.strip_prefix('\n'))
            else {
                remainder = after_tag;
                continue;
            };
            let Some(end) = after_newline.find("\n```") else {
                break;
            };
            let block = &after_newline[..end];
            diagrams.push(block.strip_suffix('\r').unwrap_or(block));
            remainder = &after_newline[end + 4..];
        }
        diagrams
    }

    #[test]
    fn cache_is_source_theme_keyed_and_evicts_the_least_recent_entry() {
        let mut cache = MermaidCache::new(2);
        let entry = |label: &str| MermaidSvg {
            svg: Arc::from(format!("<svg aria-label=\"{label}\">")),
            natural_size: Some((10, 10)),
        };
        let dark_a = cache_key("a", OxidePalette::dark());
        let dark_b = cache_key("b", OxidePalette::dark());
        let dark_c = cache_key("c", OxidePalette::dark());
        let light_a = cache_key("a", OxidePalette::light());
        assert_ne!(dark_a, light_a);
        assert_eq!(dark_a.theme, MermaidThemeVariant::Dark);

        cache.insert("a", dark_a, entry("a"));
        cache.insert("b", dark_b, entry("b"));
        assert!(cache.get("a", dark_a).is_some());
        cache.insert("c", dark_c, entry("c"));
        assert!(cache.get("b", dark_b).is_none());
        assert!(cache.get("a", dark_a).is_some());
        assert!(cache.get("a", light_a).is_none());
        assert!(cache.get("different", dark_a).is_none());

        let first = render_cached("flowchart LR; A --> B", OxidePalette::dark())
            .unwrap_or_else(|error| panic!("render dark: {error}"));
        let second = render_cached("flowchart LR; A --> B", OxidePalette::dark())
            .unwrap_or_else(|error| panic!("render cached dark: {error}"));
        assert!(Arc::ptr_eq(&first.svg, &second.svg));
        let light = render_cached("flowchart LR; A --> B", OxidePalette::light())
            .unwrap_or_else(|error| panic!("render light: {error}"));
        assert!(!Arc::ptr_eq(&first.svg, &light.svg));
        assert_ne!(first.svg, light.svg);
        assert!(first.svg.contains("#1c1c1e"));
        assert!(light.svg.contains("#fbfbfa"));
    }

    #[test]
    fn renders_stadium_shapes_and_rejects_invalid_or_unsupported_sources() {
        let source = "flowchart LR\n  Start([Start<br/>here]) -.-> Store[(Database)]\n";
        let rendered = render_cached(source, OxidePalette::light())
            .unwrap_or_else(|error| panic!("could not render required flowchart shapes: {error}"));
        assert!(rendered.svg.contains("<svg"));
        assert!(rendered.svg.contains("Start"));
        assert!(rendered.svg.contains("here"));
        assert!(rendered.svg.contains("Database"));

        for invalid in [
            "flowchart LR\n  A[unterminated --> B\n",
            "madeUpDiagram\n  A --> B\n",
        ] {
            let error = render_cached(invalid, OxidePalette::dark())
                .err()
                .unwrap_or_else(|| panic!("invalid source unexpectedly rendered: {invalid}"));
            assert!(!error.trim().is_empty());
        }
    }

    fn chain(labels: [&str; 7]) -> String {
        let boxes: Vec<String> = labels
            .iter()
            .enumerate()
            .map(|(ix, label)| format!("N{ix}[{label}]"))
            .collect();
        format!("flowchart LR\n  {}\n", boxes.join(" --> "))
    }

    /// The size of the box labels, in pixels, in a reading column 768 pixels wide.
    fn label_size(source: &str) -> f32 {
        let rendered = render_cached(source, OxidePalette::dark())
            .unwrap_or_else(|error| panic!("could not render: {error}"));
        let (width, _) = rendered.natural_size.expect("natural size");
        LABEL_FONT_SIZE * rendered.inline_width().expect("width").min(768.0) / width as f32
    }

    #[test]
    fn labels_of_a_seven_step_chain_are_forty_percent_larger_and_never_exceed_the_body() {
        // The second value is the label size before issue #1007, measured in the same column.
        for (labels, before) in [
            (
                [
                    "Idea", "Spec", "Tickets", "Build", "Verify", "Review", "Ship",
                ],
                10.57,
            ),
            (
                [
                    "Idea",
                    "Write spec",
                    "Break down tickets",
                    "Build",
                    "Verify",
                    "Review the diff",
                    "Ship",
                ],
                8.30,
            ),
            (
                [
                    "Collect the ideas",
                    "Write the spec",
                    "Break into tickets",
                    "Build the change",
                    "Verify the result",
                    "Review the diff",
                    "Ship to users",
                ],
                6.18,
            ),
        ] {
            let size = label_size(&chain(labels));
            assert!(
                size >= 1.4 * before,
                "{labels:?}: {size} is not 1.4 x {before}"
            );
            assert!(size <= BODY_FONT_SIZE + 0.05, "{labels:?}: {size}");
        }
        let small = label_size("flowchart LR\n  A[One] --> B[Two]\n");
        assert!((small - BODY_FONT_SIZE).abs() < 0.05, "{small}");
    }

    /// The layout uses fixed character widths, and the page draws the labels in Inter.
    #[test]
    fn labels_fit_their_boxes_in_the_font_the_page_draws() {
        let source = "flowchart LR\n  A[WWW MMM WWW] --> B[Break down tickets] --> C[MAXIMUM WIDTH]\n  C --> D([Stadium one]) --> E[(Database)] --> F[[Subroutine]]\n  F --> G[Überprüfung läuft] --> H[Привет мир] --> I[0123456789]\n  I --> J{Is the input valid?} --> K((Everything is done)) --> L{{Prepare the release}}\n";
        let graph = parse_mermaid_strict(source)
            .unwrap_or_else(|error| panic!("parse: {error}"))
            .graph;
        let theme = renderer_theme(OxidePalette::dark());
        let layout = compute_layout(&graph, &theme, &layout_config(&graph));
        let renderer = SvgRenderer::new(Arc::new(OxideAssets));
        let font = SvgTextFont {
            family: "Inter",
            weight: "400",
            style: "normal",
            size: LABEL_FONT_SIZE,
        };
        assert_eq!(layout.nodes.len(), 12);
        for node in layout.nodes.values() {
            for line in &node.label.lines {
                let width = renderer
                    .measure_text_width(line, &font)
                    .unwrap_or_else(|error| panic!("measure {line}: {error}"));
                // How wide the shape is at the top and bottom of a line of capitals.
                let half_line = LABEL_FONT_SIZE * 0.36;
                let room = match node.shape {
                    NodeShape::Diamond => node.width * (1.0 - 2.0 * half_line / node.height),
                    NodeShape::Circle => (node.width.powi(2) - (2.0 * half_line).powi(2)).sqrt(),
                    NodeShape::Hexagon => node.width - node.height / 4.0,
                    _ => node.width - 8.0,
                };
                assert!(
                    width <= room,
                    "{line} is {width} wide in a {:?} with room for {room}",
                    node.shape
                );
            }
        }
    }

    #[test]
    fn non_flowchart_messages_keep_their_literal_delimiters() {
        let rendered = render_cached(
            "sequenceDiagram\n  Alice->>Bob: Progress (partial\n",
            OxidePalette::dark(),
        )
        .unwrap_or_else(|error| panic!("could not render sequence message: {error}"));
        assert!(rendered.svg.contains("Progress (partial"));
    }

    #[test]
    fn renders_the_real_oxide_documentation_diagrams() {
        for document in [
            include_str!("../../../docs/architecture.md"),
            include_str!("../../../docs/terminal-lifecycle.md"),
        ] {
            let diagrams = mermaid_fences(document);
            assert!(!diagrams.is_empty());
            for source in diagrams {
                let rendered =
                    render_cached(source, OxidePalette::dark()).unwrap_or_else(|error| {
                        panic!("could not render documentation diagram: {error}\n{source}")
                    });
                assert!(rendered.svg.contains("<svg"), "{source}");
                assert!(rendered.natural_size.is_some(), "{source}");
            }
        }
    }

    #[test]
    fn arrow_labels_cover_no_box_and_no_other_label() {
        let small_state = "stateDiagram-v2\n  [*] --> Ready\n  Ready --> Running: Enter\n  Running --> Ready: end marker\n";
        let documents = [
            include_str!("../../../docs/architecture.md"),
            include_str!("../../../docs/terminal-lifecycle.md"),
        ];
        let sources = documents.into_iter().flat_map(mermaid_fences);
        let groups = "flowchart LR\n  subgraph App[Oxide app]\n    A[Shell] -->|asks for a file| B[Core]\n    B -->|answers| A\n  end\n  B -->|spawns| C[(Store)]\n  C -->|retries later| C\n";
        let class = "classDiagram\n  Animal <|-- Duck : is a\n  Animal \"1\" --> \"many\" Leg : has\n  Duck --> Pond : swims in\n";
        let relations = "erDiagram\n  USER ||--o{ ORDER : places\n  ORDER ||--|{ LINE : contains\n  USER ||--o{ ADDRESS : uses\n";
        for source in sources.chain([small_state, groups, class, relations]) {
            let graph = parse_mermaid_strict(source)
                .unwrap_or_else(|error| panic!("parse: {error}"))
                .graph;
            let theme = renderer_theme(OxidePalette::dark());
            let layout = lay_out(&graph, &theme, &layout_config(&graph));
            let obstacles = obstacles(&layout);
            let labels: Vec<Area> = layout.edges.iter().filter_map(Area::of_label).collect();
            for (ix, label) in labels.iter().enumerate() {
                assert!(
                    label.x >= 0.0
                        && label.y >= 0.0
                        && label.x + label.width <= layout.width
                        && label.y + label.height <= layout.height,
                    "a label is cut off in:\n{source}"
                );
                for other in obstacles.iter().chain(&labels[ix + 1..]) {
                    assert!(
                        label.overlap(*other) == 0.0,
                        "{label:?} covers {other:?} in:\n{source}"
                    );
                }
            }
        }
    }

    #[test]
    fn mermaid_fences_handles_crlf_line_endings() {
        let document = "# Title\r\n\r\n```mermaid\r\nflowchart LR\r\n  A --> B\r\n```\r\n";
        let diagrams = mermaid_fences(document);
        assert_eq!(diagrams, vec!["flowchart LR\r\n  A --> B"]);
        let rendered = render_cached(diagrams[0], OxidePalette::dark())
            .unwrap_or_else(|error| panic!("could not render CRLF diagram: {error}"));
        assert!(rendered.svg.contains("<svg"));
    }
}
