//! Composite completion provider: live LSP (with client-side filtering, ranking,
//! buffer-word merging, and snippet expansion) when Ready, and context-aware
//! local buffer-word + language-keyword fallback completions otherwise.

use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::sync::{Arc, Mutex};

use gpui_kit::component::input::{CompletionProvider, Rope, RopeExt as _};
use gpui_kit::{App, Task, Window};
use lsp_types::{
    CompletionContext, CompletionItem, CompletionItemKind, CompletionResponse, CompletionTextEdit,
    InsertTextFormat, Range as LspRange, TextEdit,
};
use oxide_code::indentation::is_html_void_tag;
use oxide_code::snippets::{ParsedSnippet, parse_snippet};
use oxide_core::LockExt as _;

use super::lsp::OxideLspProvider;

const MAX_COMPLETION_ITEMS: usize = 80;
const MAX_FALLBACK_ITEMS: usize = 60;
const MAX_BUFFER_WORDS: usize = 5_000;
const MAX_SNIPPET_CACHE: usize = 128;

/// Per-tab cache of recently returned expanded snippets, keyed by their expanded plain text.
#[derive(Clone, Default)]
pub struct SnippetRegistry {
    inner: Arc<Mutex<Vec<ParsedSnippet>>>,
}

impl SnippetRegistry {
    pub fn record(&self, parsed: ParsedSnippet) {
        let mut guard = self.inner.lock_recover();
        if let Some(existing) = guard.iter_mut().find(|p| p.text == parsed.text) {
            *existing = parsed;
            return;
        }
        if guard.len() >= MAX_SNIPPET_CACHE {
            guard.remove(0);
        }
        guard.push(parsed);
    }

    pub fn take_matching(&self, text: &str) -> Option<ParsedSnippet> {
        let guard = self.inner.lock_recover();
        guard.iter().rev().find(|p| p.text == text).cloned()
    }

    pub fn snapshot(&self) -> Vec<ParsedSnippet> {
        self.inner.lock_recover().clone()
    }
}

/// Completion provider attached to every text tab in the Code workspace.
///
/// Delegates to `OxideLspProvider` when a language server is `Ready` (filtering,
/// ranking, and merging buffer-local identifiers), and falls back to context-aware
/// local buffer-word + language-keyword completions otherwise.
pub struct OxideCompositeCompletionProvider {
    lsp: Option<OxideLspProvider>,
    language: String,
    snippets: SnippetRegistry,
}

impl OxideCompositeCompletionProvider {
    pub fn new(
        lsp: Option<OxideLspProvider>,
        language: impl Into<String>,
        snippets: SnippetRegistry,
    ) -> Self {
        Self {
            lsp,
            language: language.into(),
            snippets,
        }
    }
}

impl CompletionProvider for OxideCompositeCompletionProvider {
    fn completions(
        &self,
        text: &Rope,
        offset: usize,
        trigger: CompletionContext,
        _window: &mut Window,
        cx: &mut App,
    ) -> Task<gpui_kit::Result<CompletionResponse>> {
        if let Some(lsp) = &self.lsp {
            let prefix_range = prefix_range_for_lang(text, offset, &self.language);
            let start_pos = text.offset_to_position(prefix_range.start.min(text.len()));
            let end_pos = text.offset_to_position(prefix_range.end.min(text.len()));
            let prefix_lsp_range = LspRange::new(start_pos, end_pos);
            let text_clone = text.clone();
            let language = self.language.clone();
            let resolver = lsp.resolve_handle(cx);
            let task = lsp.fetch_raw_completions(text, offset, &trigger, cx);
            let snippets = self.snippets.clone();
            let executor = cx.background_executor().clone();
            return executor.spawn(async move {
                let response = task.await?;
                let raw_items = match response {
                    CompletionResponse::Array(items) => items,
                    CompletionResponse::List(list) => list.items,
                };
                let (mut items, lsp_indices) =
                    filter_and_rank_lsp_items(raw_items, &text_clone, offset, &language);
                if let Some(resolver) = resolver {
                    let top_lsp: Vec<usize> = lsp_indices.into_iter().take(5).collect();
                    resolver.resolve_items(&mut items, &top_lsp).await;
                }
                normalize_completion_items(&mut items, prefix_lsp_range, &snippets);
                Ok(CompletionResponse::Array(items))
            });
        }

        let items =
            local_fallback_completions_with_snippets(text, offset, &self.language, &self.snippets);
        Task::ready(Ok(CompletionResponse::Array(items)))
    }

    fn is_completion_trigger(&self, offset: usize, new_text: &str, cx: &mut App) -> bool {
        if let Some(lsp) = &self.lsp {
            return lsp.is_completion_trigger(offset, new_text, cx);
        }
        is_identifier_trigger_for_lang(new_text, &self.language)
            || (self.language == "html" && matches!(new_text, "<" | "/"))
    }
}

pub fn is_ident_char_for_lang(ch: char, language: &str) -> bool {
    ch.is_alphanumeric() || ch == '_' || (matches!(language, "html" | "css" | "scss") && ch == '-')
}

pub fn is_identifier_trigger_for_lang(new_text: &str, language: &str) -> bool {
    !new_text.is_empty()
        && !new_text.contains('\n')
        && !new_text.contains('\r')
        && new_text
            .chars()
            .all(|ch| is_ident_char_for_lang(ch, language))
}

pub fn prefix_range_for_lang(text: &Rope, offset: usize, language: &str) -> Range<usize> {
    let clamped = offset.min(text.len());
    let word_len: usize = text
        .chars_at(clamped)
        .reversed()
        .take_while(|ch| is_ident_char_for_lang(*ch, language))
        .map(char::len_utf8)
        .sum();
    (clamped - word_len)..clamped
}

fn is_member_access_context(text: &Rope, prefix_start: usize) -> bool {
    let clamped = prefix_start.min(text.len());
    let tail: String = text
        .chars_at(clamped)
        .reversed()
        .take(2)
        .collect::<Vec<char>>()
        .into_iter()
        .rev()
        .collect();
    tail.ends_with('.') || tail.ends_with("::") || tail.ends_with("->")
}

/// Match quality metadata returned by [`score_completion_match`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MatchScore {
    /// Lower is better:
    /// - 0: exact case-sensitive match
    /// - 1: exact case-sensitive prefix
    /// - 2: exact case-insensitive match
    /// - 3: case-insensitive prefix
    /// - 4: contiguous substring at a word boundary
    /// - 5: word-boundary acronym / multi-segment prefix match
    /// - 6: contiguous mid-word substring (only when `query` has >= 2 chars)
    pub tier: u8,
    pub case_mismatch: bool,
    pub start_idx: usize,
    pub gap_penalty: usize,
    pub ranges: Vec<Range<usize>>,
}

fn chars_eq_ignore_case(left: char, right: char) -> bool {
    left == right
        || left.eq_ignore_ascii_case(&right)
        || left.to_lowercase().eq(right.to_lowercase())
}

fn is_separator_char(ch: char) -> bool {
    matches!(
        ch,
        '_' | '-' | '.' | '/' | ':' | '(' | ')' | '<' | '>' | ' ' | '!'
    )
}

fn is_word_boundary(chars: &[(usize, char)], idx: usize) -> bool {
    if idx == 0 {
        return true;
    }
    let prev = chars[idx - 1].1;
    let cur = chars[idx].1;
    if is_separator_char(prev) {
        return true;
    }
    if prev.is_lowercase() && cur.is_uppercase() {
        return true;
    }
    if prev.is_uppercase()
        && cur.is_uppercase()
        && let Some(&(_, next)) = chars.get(idx + 1)
        && next.is_lowercase()
    {
        return true;
    }
    false
}

fn merge_byte_ranges(indices: &[usize], chars: &[(usize, char)]) -> Vec<Range<usize>> {
    let mut ranges: Vec<Range<usize>> = Vec::new();
    for &ci in indices {
        let (start, ch) = chars[ci];
        let end = start + ch.len_utf8();
        if let Some(last) = ranges.last_mut()
            && last.end == start
        {
            last.end = end;
            continue;
        }
        ranges.push(start..end);
    }
    ranges
}

/// Scores and highlights a completion `candidate` against `query` using strict
/// IDE-style prefix, word-boundary, acronym, and substring tiers.
///
/// Returns `None` when the candidate does not match (so unrelated items like
/// `pub(super)` or `trait` for query `"us"` are rejected).
pub fn score_completion_match(candidate: &str, query: &str) -> Option<MatchScore> {
    if query.is_empty() {
        return Some(MatchScore {
            tier: 0,
            case_mismatch: false,
            start_idx: 0,
            gap_penalty: 0,
            ranges: Vec::new(),
        });
    }

    let query_chars: Vec<char> = query.chars().collect();
    let cand_chars: Vec<(usize, char)> = candidate.char_indices().collect();
    if cand_chars.len() < query_chars.len() {
        return None;
    }

    // Tier 0: exact case-sensitive match.
    if candidate == query {
        return Some(MatchScore {
            tier: 0,
            case_mismatch: false,
            start_idx: 0,
            gap_penalty: 0,
            ranges: std::iter::once(0..candidate.len()).collect(),
        });
    }

    // Tier 1: exact case-sensitive prefix.
    if candidate.starts_with(query) {
        return Some(MatchScore {
            tier: 1,
            case_mismatch: false,
            start_idx: 0,
            gap_penalty: 0,
            ranges: std::iter::once(0..query.len()).collect(),
        });
    }

    // Tier 2 & 3: case-insensitive exact match and prefix.
    let prefix_ci = query_chars
        .iter()
        .zip(cand_chars.iter())
        .all(|(&q, &(_, c))| chars_eq_ignore_case(q, c));
    if prefix_ci {
        let end = if cand_chars.len() == query_chars.len() {
            candidate.len()
        } else {
            let (last_idx, last_ch) = cand_chars[query_chars.len() - 1];
            last_idx + last_ch.len_utf8()
        };
        let tier = if cand_chars.len() == query_chars.len() {
            2
        } else {
            3
        };
        return Some(MatchScore {
            tier,
            case_mismatch: true,
            start_idx: 0,
            gap_penalty: 0,
            ranges: std::iter::once(0..end).collect(),
        });
    }

    // Tier 4: contiguous substring starting at a word boundary.
    let max_start = cand_chars.len() - query_chars.len();
    let mut best_boundary_sub: Option<(bool, usize, Range<usize>)> = None;
    for start in 1..=max_start {
        if !is_word_boundary(&cand_chars, start) {
            continue;
        }
        let mut all_match = true;
        let mut exact_case = true;
        for (offset, &q) in query_chars.iter().enumerate() {
            let c = cand_chars[start + offset].1;
            if !chars_eq_ignore_case(q, c) {
                all_match = false;
                break;
            }
            if q != c {
                exact_case = false;
            }
        }
        if all_match {
            let byte_start = cand_chars[start].0;
            let (last_off, last_ch) = cand_chars[start + query_chars.len() - 1];
            let byte_end = last_off + last_ch.len_utf8();
            let case_mismatch = !exact_case;
            let replace = match &best_boundary_sub {
                None => true,
                Some((best_cm, best_start, _)) => (case_mismatch, start) < (*best_cm, *best_start),
            };
            if replace {
                best_boundary_sub = Some((case_mismatch, start, byte_start..byte_end));
            }
        }
    }
    if let Some((case_mismatch, start_idx, range)) = best_boundary_sub {
        return Some(MatchScore {
            tier: 4,
            case_mismatch,
            start_idx,
            gap_penalty: 0,
            ranges: vec![range],
        });
    }

    // Tier 5: word-boundary acronym / multi-segment prefix match.
    if query_chars.len() >= 2
        && let Some((case_mismatch, start_idx, gap_penalty, matched_indices)) =
            match_word_boundary_acronym(&cand_chars, &query_chars)
    {
        return Some(MatchScore {
            tier: 5,
            case_mismatch,
            start_idx,
            gap_penalty,
            ranges: merge_byte_ranges(&matched_indices, &cand_chars),
        });
    }

    // Tier 6: contiguous mid-word substring (only when query has >= 2 chars).
    if query_chars.len() >= 2 {
        let mut best_mid: Option<(bool, usize, Range<usize>)> = None;
        for start in 1..=max_start {
            let mut all_match = true;
            let mut exact_case = true;
            for (offset, &q) in query_chars.iter().enumerate() {
                let c = cand_chars[start + offset].1;
                if !chars_eq_ignore_case(q, c) {
                    all_match = false;
                    break;
                }
                if q != c {
                    exact_case = false;
                }
            }
            if all_match {
                let byte_start = cand_chars[start].0;
                let (last_off, last_ch) = cand_chars[start + query_chars.len() - 1];
                let byte_end = last_off + last_ch.len_utf8();
                let case_mismatch = !exact_case;
                let replace = match &best_mid {
                    None => true,
                    Some((best_cm, best_start, _)) => {
                        (case_mismatch, start) < (*best_cm, *best_start)
                    }
                };
                if replace {
                    best_mid = Some((case_mismatch, start, byte_start..byte_end));
                }
            }
        }
        if let Some((case_mismatch, start_idx, range)) = best_mid {
            return Some(MatchScore {
                tier: 6,
                case_mismatch,
                start_idx,
                gap_penalty: 0,
                ranges: vec![range],
            });
        }
    }

    None
}

fn match_word_boundary_acronym(
    cand_chars: &[(usize, char)],
    query_chars: &[char],
) -> Option<(bool, usize, usize, Vec<usize>)> {
    struct Best {
        case_mismatch: bool,
        start_idx: usize,
        gap_penalty: usize,
        indices: Vec<usize>,
    }

    struct Search<'a> {
        cand: &'a [(usize, char)],
        query: &'a [char],
        chosen: Vec<usize>,
        best: Option<Best>,
    }

    fn dfs(
        search: &mut Search<'_>,
        qi: usize,
        min_ci: usize,
        prev_ci: Option<usize>,
        case_mismatch: bool,
        gap_penalty: usize,
    ) {
        if qi == search.query.len() {
            let start_idx = search.chosen.first().copied().unwrap_or(0);
            let better = match &search.best {
                None => true,
                Some(b) => {
                    (case_mismatch, start_idx, gap_penalty)
                        < (b.case_mismatch, b.start_idx, b.gap_penalty)
                }
            };
            if better {
                search.best = Some(Best {
                    case_mismatch,
                    start_idx,
                    gap_penalty,
                    indices: search.chosen.clone(),
                });
            }
            return;
        }

        let remaining_q = search.query.len() - qi;
        if min_ci + remaining_q > search.cand.len() {
            return;
        }
        let max_ci = search.cand.len() - remaining_q;
        let q = search.query[qi];

        for ci in min_ci..=max_ci {
            let is_contiguous = prev_ci.is_some_and(|prev| ci == prev + 1);
            let allowed = if qi == 0 {
                is_word_boundary(search.cand, ci)
            } else {
                is_contiguous || is_word_boundary(search.cand, ci)
            };
            if !allowed {
                continue;
            }
            let c = search.cand[ci].1;
            if !chars_eq_ignore_case(q, c) {
                continue;
            }
            let next_cm = case_mismatch || q != c;
            let added_gap = match prev_ci {
                Some(prev) if ci > prev + 1 => ci - prev - 1,
                _ => 0,
            };
            let next_gap = gap_penalty + added_gap;
            if let Some(b) = &search.best
                && let Some(&start) = search.chosen.first()
                && (next_cm, start, next_gap) >= (b.case_mismatch, b.start_idx, b.gap_penalty)
            {
                continue;
            }
            search.chosen.push(ci);
            dfs(search, qi + 1, ci + 1, Some(ci), next_cm, next_gap);
            search.chosen.pop();
        }
    }

    let mut search = Search {
        cand: cand_chars,
        query: query_chars,
        chosen: Vec::with_capacity(query_chars.len()),
        best: None,
    };
    dfs(&mut search, 0, 0, None, false, 0);
    search
        .best
        .map(|b| (b.case_mismatch, b.start_idx, b.gap_penalty, b.indices))
}

/// Highlights the matched characters of a completion item's label for `gpui-kit`'s
/// completion menu.
pub fn highlight_completion_match(query: &str, item: &CompletionItem) -> Vec<Range<usize>> {
    score_completion_match(&item.label, query)
        .map(|s| s.ranges)
        .unwrap_or_default()
}

fn leading_identifier_token<'a>(s: &'a str, language: &str) -> &'a str {
    let end = s
        .char_indices()
        .take_while(|&(_, ch)| is_ident_char_for_lang(ch, language))
        .last()
        .map(|(idx, ch)| idx + ch.len_utf8())
        .unwrap_or(0);
    &s[..end]
}

fn active_word_range_for_lang(text: &Rope, offset: usize, language: &str) -> Range<usize> {
    let clamped = offset.min(text.len());
    let prefix_range = prefix_range_for_lang(text, clamped, language);
    let tail_len: usize = text
        .chars_at(clamped)
        .take_while(|ch| is_ident_char_for_lang(*ch, language))
        .map(char::len_utf8)
        .sum();
    prefix_range.start..(clamped + tail_len)
}

/// Filters raw LSP completion items against the current typed prefix, merges
/// buffer-local identifiers when not in member-access position, and ranks by
/// match tier, preselect, LSP sortText, and in-file usage frequency.
///
/// Returns `(ranked_items, lsp_item_indices)` so callers only invoke
/// `completionItem/resolve` on LSP-origin items.
pub fn filter_and_rank_lsp_items(
    items: Vec<CompletionItem>,
    text: &Rope,
    offset: usize,
    language: &str,
) -> (Vec<CompletionItem>, Vec<usize>) {
    let clamped = offset.min(text.len());
    let prefix_range = prefix_range_for_lang(text, clamped, language);
    let prefix = text.slice(prefix_range.clone()).to_string();
    let start_pos = text.offset_to_position(prefix_range.start.min(text.len()));
    let end_pos = text.offset_to_position(prefix_range.end.min(text.len()));
    let prefix_lsp_range = LspRange::new(start_pos, end_pos);

    let active_word_range = active_word_range_for_lang(text, clamped, language);
    let full_text = text.to_string();
    let buffer_counts = extract_buffer_word_map(&full_text, &active_word_range, language);
    let member_access = is_member_access_context(text, prefix_range.start);

    if prefix.is_empty() {
        if items.is_empty() && !member_access {
            let fallback = local_fallback_completions(text, offset, language);
            return (fallback, Vec::new());
        }
        let mut indexed: Vec<(usize, CompletionItem)> = items.into_iter().enumerate().collect();
        indexed.sort_by(|(idx_a, a), (idx_b, b)| {
            let pre_a = a.preselect.unwrap_or(false);
            let pre_b = b.preselect.unwrap_or(false);
            pre_b
                .cmp(&pre_a)
                .then_with(|| match (&a.sort_text, &b.sort_text) {
                    (Some(sa), Some(sb)) => sa.cmp(sb),
                    _ => Ordering::Equal,
                })
                .then_with(|| idx_a.cmp(idx_b))
        });
        indexed.truncate(MAX_COMPLETION_ITEMS);
        let lsp_indices: Vec<usize> = (0..indexed.len()).collect();
        let out = indexed.into_iter().map(|(_, item)| item).collect();
        return (out, lsp_indices);
    }

    struct RankedCandidate {
        item: CompletionItem,
        score: MatchScore,
        is_buffer_only: bool,
        preselect: bool,
        buffer_count: usize,
        orig_idx: usize,
    }

    let mut ranked: Vec<RankedCandidate> = Vec::new();
    let mut covered_words: HashSet<String> = HashSet::new();

    for (orig_idx, item) in items.into_iter().enumerate() {
        let match_target = item.filter_text.as_deref().unwrap_or(&item.label);
        let Some(score) = score_completion_match(match_target, &prefix)
            .or_else(|| score_completion_match(&item.label, &prefix))
        else {
            continue;
        };

        covered_words.insert(item.label.clone());
        if let Some(ft) = &item.filter_text {
            covered_words.insert(ft.clone());
        }
        let lead = leading_identifier_token(match_target, language);
        if !lead.is_empty() {
            covered_words.insert(lead.to_string());
        }
        let label_lead = leading_identifier_token(&item.label, language);
        if !label_lead.is_empty() {
            covered_words.insert(label_lead.to_string());
        }

        let buffer_count = buffer_counts
            .get(lead)
            .or_else(|| buffer_counts.get(label_lead))
            .copied()
            .unwrap_or(0);
        let preselect = item.preselect.unwrap_or(false);

        ranked.push(RankedCandidate {
            item,
            score,
            is_buffer_only: false,
            preselect,
            buffer_count,
            orig_idx,
        });
    }

    if !member_access {
        for (word, count) in &buffer_counts {
            if covered_words.contains(word.as_str()) {
                continue;
            }
            let Some(score) = score_completion_match(word, &prefix) else {
                continue;
            };
            ranked.push(RankedCandidate {
                item: CompletionItem {
                    label: word.clone(),
                    kind: Some(CompletionItemKind::TEXT),
                    detail: Some("buffer".to_string()),
                    text_edit: Some(CompletionTextEdit::Edit(TextEdit {
                        range: prefix_lsp_range,
                        new_text: word.clone(),
                    })),
                    ..Default::default()
                },
                score,
                is_buffer_only: true,
                preselect: false,
                buffer_count: *count,
                orig_idx: usize::MAX,
            });
        }
    }

    ranked.sort_by(|a, b| {
        a.score
            .tier
            .cmp(&b.score.tier)
            .then_with(|| a.is_buffer_only.cmp(&b.is_buffer_only))
            .then_with(|| {
                if !a.is_buffer_only && !b.is_buffer_only {
                    b.preselect
                        .cmp(&a.preselect)
                        .then_with(|| a.score.case_mismatch.cmp(&b.score.case_mismatch))
                        .then_with(|| a.score.start_idx.cmp(&b.score.start_idx))
                        .then_with(|| a.score.gap_penalty.cmp(&b.score.gap_penalty))
                        .then_with(|| match (&a.item.sort_text, &b.item.sort_text) {
                            (Some(sa), Some(sb)) => sa.cmp(sb),
                            _ => Ordering::Equal,
                        })
                        .then_with(|| b.buffer_count.cmp(&a.buffer_count))
                        .then_with(|| a.orig_idx.cmp(&b.orig_idx))
                } else {
                    a.score
                        .case_mismatch
                        .cmp(&b.score.case_mismatch)
                        .then_with(|| a.score.start_idx.cmp(&b.score.start_idx))
                        .then_with(|| a.score.gap_penalty.cmp(&b.score.gap_penalty))
                        .then_with(|| b.buffer_count.cmp(&a.buffer_count))
                        .then_with(|| a.item.label.len().cmp(&b.item.label.len()))
                        .then_with(|| a.item.label.cmp(&b.item.label))
                }
            })
    });

    ranked.truncate(MAX_COMPLETION_ITEMS);
    let mut lsp_indices = Vec::new();
    let mut out = Vec::with_capacity(ranked.len());
    for (idx, candidate) in ranked.into_iter().enumerate() {
        if !candidate.is_buffer_only {
            lsp_indices.push(idx);
        }
        out.push(candidate.item);
    }
    (out, lsp_indices)
}

fn normalize_completion_items(
    items: &mut [CompletionItem],
    prefix_lsp_range: LspRange,
    snippets: &SnippetRegistry,
) {
    for item in items.iter_mut() {
        if item.insert_text_format == Some(InsertTextFormat::SNIPPET) {
            let raw_snippet = match item.text_edit.as_ref() {
                Some(CompletionTextEdit::Edit(edit)) => edit.new_text.clone(),
                Some(CompletionTextEdit::InsertAndReplace(edit)) => edit.new_text.clone(),
                None => item
                    .insert_text
                    .clone()
                    .unwrap_or_else(|| item.label.clone()),
            };

            let parsed = parse_snippet(&raw_snippet);
            let expanded = parsed.text.clone();
            snippets.record(parsed);

            match item.text_edit.as_mut() {
                Some(CompletionTextEdit::Edit(edit)) => {
                    edit.new_text = expanded;
                }
                Some(CompletionTextEdit::InsertAndReplace(edit)) => {
                    edit.new_text = expanded;
                }
                None => {
                    item.text_edit = Some(CompletionTextEdit::Edit(TextEdit {
                        range: prefix_lsp_range,
                        new_text: expanded,
                    }));
                    item.insert_text = None;
                }
            }
            item.insert_text_format = Some(InsertTextFormat::PLAIN_TEXT);
            continue;
        }

        // Ensure `gpui-base`'s `insert_completion` replaces the typed prefix rather
        // than appending after it when `text_edit` is `None`.
        if item.text_edit.is_none() {
            let new_text = item
                .insert_text
                .take()
                .unwrap_or_else(|| item.label.clone());
            item.text_edit = Some(CompletionTextEdit::Edit(TextEdit {
                range: prefix_lsp_range,
                new_text,
            }));
        }
    }
}

/// Computes ranked buffer-word and language-keyword completions for `offset` in `text`.
pub fn local_fallback_completions(
    text: &Rope,
    offset: usize,
    language: &str,
) -> Vec<CompletionItem> {
    let snippets = SnippetRegistry::default();
    local_fallback_completions_with_snippets(text, offset, language, &snippets)
}

fn local_fallback_completions_with_snippets(
    text: &Rope,
    offset: usize,
    language: &str,
    snippets: &SnippetRegistry,
) -> Vec<CompletionItem> {
    if language == "html" {
        return html_fallback_completions(text, offset, snippets);
    }

    let clamped = offset.min(text.len());
    let prefix_range = prefix_range_for_lang(text, clamped, language);
    let prefix = text.slice(prefix_range.clone()).to_string();
    let start_pos = text.offset_to_position(prefix_range.start.min(text.len()));
    let end_pos = text.offset_to_position(prefix_range.end.min(text.len()));
    let prefix_lsp_range = LspRange::new(start_pos, end_pos);

    let active_word_range = active_word_range_for_lang(text, clamped, language);
    let full_text = text.to_string();
    let buffer_words = extract_buffer_word_map(&full_text, &active_word_range, language);

    let keywords = language_keywords(language);
    let keyword_set: HashSet<&str> = keywords.iter().copied().collect();

    struct Candidate<'a> {
        label: &'a str,
        is_keyword: bool,
        count: usize,
        score: MatchScore,
    }

    let mut seen: HashSet<&str> = HashSet::new();
    let mut candidates: Vec<Candidate<'_>> = Vec::new();

    for (word, count) in &buffer_words {
        if !seen.insert(word.as_str()) {
            continue;
        }
        if let Some(score) = score_completion_match(word, &prefix) {
            candidates.push(Candidate {
                label: word.as_str(),
                is_keyword: keyword_set.contains(word.as_str()),
                count: *count,
                score,
            });
        }
    }

    for &kw in keywords {
        if !seen.insert(kw) {
            continue;
        }
        if let Some(score) = score_completion_match(kw, &prefix) {
            candidates.push(Candidate {
                label: kw,
                is_keyword: true,
                count: 0,
                score,
            });
        }
    }

    candidates.sort_by(|a, b| {
        a.score
            .tier
            .cmp(&b.score.tier)
            .then_with(|| a.score.case_mismatch.cmp(&b.score.case_mismatch))
            .then_with(|| a.score.start_idx.cmp(&b.score.start_idx))
            .then_with(|| a.score.gap_penalty.cmp(&b.score.gap_penalty))
            .then_with(|| b.count.cmp(&a.count))
            .then_with(|| a.is_keyword.cmp(&b.is_keyword))
            .then_with(|| a.label.len().cmp(&b.label.len()))
            .then_with(|| a.label.cmp(b.label))
    });

    candidates
        .into_iter()
        .take(MAX_FALLBACK_ITEMS)
        .map(|c| CompletionItem {
            label: c.label.to_string(),
            kind: Some(if c.is_keyword {
                CompletionItemKind::KEYWORD
            } else {
                CompletionItemKind::TEXT
            }),
            detail: Some(if c.is_keyword {
                "keyword".to_string()
            } else {
                "buffer".to_string()
            }),
            text_edit: Some(CompletionTextEdit::Edit(TextEdit {
                range: prefix_lsp_range,
                new_text: c.label.to_string(),
            })),
            ..Default::default()
        })
        .collect()
}

fn extract_buffer_word_map(
    text: &str,
    active_word_range: &Range<usize>,
    language: &str,
) -> HashMap<String, usize> {
    let mut counts: HashMap<String, usize> = HashMap::new();
    let mut start: Option<usize> = None;

    for (idx, ch) in text.char_indices() {
        if is_ident_char_for_lang(ch, language) {
            if start.is_none() {
                start = Some(idx);
            }
        } else if let Some(s) = start.take() {
            record_word(text, s..idx, active_word_range, &mut counts);
            if counts.len() >= MAX_BUFFER_WORDS {
                break;
            }
        }
    }
    if let Some(s) = start
        && counts.len() < MAX_BUFFER_WORDS
    {
        record_word(text, s..text.len(), active_word_range, &mut counts);
    }

    counts
}

fn record_word(
    text: &str,
    range: Range<usize>,
    active_word_range: &Range<usize>,
    counts: &mut HashMap<String, usize>,
) {
    if range == *active_word_range {
        return;
    }
    let word = &text[range];
    if word.len() < 2 {
        return;
    }
    let Some(first) = word.chars().next() else {
        return;
    };
    if first.is_ascii_digit() || first == '-' {
        return;
    }
    *counts.entry(word.to_string()).or_insert(0) += 1;
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum HtmlContext {
    ClosingTag {
        prefix_start: usize,
        prefix: String,
    },
    TagName {
        prefix_start: usize,
        prefix: String,
    },
    AttributeName {
        tag_name: String,
        prefix_start: usize,
        prefix: String,
    },
    AttributeValue {
        tag_name: String,
        attr_name: String,
        prefix_start: usize,
        prefix: String,
    },
    TextContent,
}

fn is_inside_html_raw_text_tag(before: &str) -> bool {
    let lower = before.to_ascii_lowercase();
    for tag in ["script", "style"] {
        let open_needle = format!("<{tag}");
        let close_needle = format!("</{tag}");
        if let Some(open_pos) = lower.rfind(&open_needle) {
            let after_open = &lower[open_pos + open_needle.len()..];
            let valid_open = after_open
                .chars()
                .next()
                .is_some_and(|c| c.is_whitespace() || c == '>');
            if valid_open && let Some(gt_rel) = after_open.find('>') {
                let content_start = open_pos + open_needle.len() + gt_rel + 1;
                if lower[content_start..].rfind(&close_needle).is_none() {
                    return true;
                }
            }
        }
    }
    false
}

fn detect_html_context(text: &str, offset: usize) -> HtmlContext {
    let clamped = offset.min(text.len());
    let before = &text[..clamped];

    // Inside HTML comment `<!-- ...`.
    if let Some(comment_start) = before.rfind("<!--")
        && before[comment_start + 4..].rfind("-->").is_none()
    {
        return HtmlContext::TextContent;
    }

    if is_inside_html_raw_text_tag(before) {
        return HtmlContext::TextContent;
    }

    // Scan forward to find an unclosed `<` outside comments and quoted attribute values.
    let bytes = before.as_bytes();
    let mut i = 0usize;
    let mut lt_pos: Option<usize> = None;
    let mut in_quote: Option<u8> = None;
    while i < bytes.len() {
        if lt_pos.is_none() && before[i..].starts_with("<!--") {
            if let Some(end) = before[i + 4..].find("-->") {
                i = i + 4 + end + 3;
                continue;
            }
            return HtmlContext::TextContent;
        }
        let b = bytes[i];
        if lt_pos.is_some() {
            if let Some(q) = in_quote {
                if b == q {
                    in_quote = None;
                }
            } else if b == b'"' || b == b'\'' {
                in_quote = Some(b);
            } else if b == b'>' {
                lt_pos = None;
            }
        } else if b == b'<' {
            lt_pos = Some(i);
            in_quote = None;
        }
        i += 1;
    }

    let Some(lt_idx) = lt_pos else {
        return HtmlContext::TextContent;
    };

    let after_lt = &before[lt_idx + 1..];
    if let Some(rest) = after_lt.strip_prefix('/') {
        let valid_closing = rest
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_');
        if valid_closing {
            return HtmlContext::ClosingTag {
                prefix_start: lt_idx + 2,
                prefix: rest.to_string(),
            };
        }
        return HtmlContext::TextContent;
    }

    // Check if we are still typing the tag name (no whitespace after `<`).
    if after_lt
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '!')
    {
        return HtmlContext::TagName {
            prefix_start: lt_idx + 1,
            prefix: after_lt.to_string(),
        };
    }

    // Extract the tag name after `<`.
    let tag_end = after_lt
        .find(|c: char| c.is_whitespace())
        .unwrap_or(after_lt.len());
    let tag_name = after_lt[..tag_end].to_ascii_lowercase();
    if tag_name.is_empty() || tag_name.starts_with('!') || tag_name.starts_with('?') {
        return HtmlContext::TextContent;
    }

    let attr_region = &after_lt[tag_end..];
    let attr_region_start = lt_idx + 1 + tag_end;

    // Walk forward through `attr_region` to detect quote state and current attribute.
    let mut active_quote: Option<(u8, usize)> = None;
    let mut last_attr_name: Option<String> = None;
    let mut token_start: Option<usize> = None;
    let mut seen_eq = false;

    for (rel_idx, ch) in attr_region.char_indices() {
        if let Some((q, _)) = active_quote {
            if ch as u8 == q && ch.len_utf8() == 1 {
                active_quote = None;
                seen_eq = false;
                last_attr_name = None;
            }
            continue;
        }
        if ch == '"' || ch == '\'' {
            active_quote = Some((ch as u8, attr_region_start + rel_idx + 1));
            token_start = None;
        } else if ch == '=' {
            if let Some(ts) = token_start.take() {
                last_attr_name = Some(attr_region[ts..rel_idx].trim().to_ascii_lowercase());
            }
            seen_eq = true;
        } else if ch.is_whitespace() {
            if let Some(ts) = token_start.take() {
                last_attr_name = Some(attr_region[ts..rel_idx].trim().to_ascii_lowercase());
            }
            if !seen_eq {
                last_attr_name = None;
            }
        } else {
            if token_start.is_none() {
                token_start = Some(rel_idx);
            }
            seen_eq = false;
        }
    }

    if let Some((_, val_start)) = active_quote {
        return HtmlContext::AttributeValue {
            tag_name,
            attr_name: last_attr_name.unwrap_or_default(),
            prefix_start: val_start,
            prefix: before[val_start..].to_string(),
        };
    }

    let prefix_start = match token_start {
        Some(ts) => attr_region_start + ts,
        None => clamped,
    };
    HtmlContext::AttributeName {
        tag_name,
        prefix_start,
        prefix: before[prefix_start..].to_string(),
    }
}

fn unclosed_html_tags(before: &str) -> Vec<String> {
    let mut stack: Vec<String> = Vec::new();
    let bytes = before.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        if before[i..].starts_with("<!--") {
            if let Some(end) = before[i + 4..].find("-->") {
                i = i + 4 + end + 3;
                continue;
            }
            break;
        }
        if bytes[i] != b'<' {
            i += 1;
            continue;
        }
        // Find matching unquoted `>`.
        let mut j = i + 1;
        let mut quote: Option<u8> = None;
        while j < bytes.len() {
            let b = bytes[j];
            if let Some(q) = quote {
                if b == q {
                    quote = None;
                }
            } else if b == b'"' || b == b'\'' {
                quote = Some(b);
            } else if b == b'>' {
                break;
            }
            j += 1;
        }
        if j >= bytes.len() {
            break;
        }
        let inside = before[i + 1..j].trim();
        if let Some(close_name) = inside.strip_prefix('/') {
            let name = close_name
                .split_whitespace()
                .next()
                .unwrap_or("")
                .to_ascii_lowercase();
            if !name.is_empty()
                && let Some(pos) = stack.iter().rposition(|t| *t == name)
            {
                stack.truncate(pos);
            }
        } else if !inside.starts_with('!') && !inside.starts_with('?') && !inside.ends_with('/') {
            let name = inside
                .split_whitespace()
                .next()
                .unwrap_or("")
                .to_ascii_lowercase();
            if !name.is_empty()
                && name
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
                && !is_html_void_tag(&name)
            {
                stack.push(name);
            }
        }
        i = j + 1;
    }
    stack
}

fn html_fallback_completions(
    text: &Rope,
    offset: usize,
    snippets: &SnippetRegistry,
) -> Vec<CompletionItem> {
    let clamped = offset.min(text.len());
    let full_text = text.to_string();
    let ctx = detect_html_context(&full_text, clamped);

    match ctx {
        HtmlContext::ClosingTag {
            prefix_start,
            prefix,
        } => {
            let replace_range = LspRange::new(
                text.offset_to_position(prefix_start),
                text.offset_to_position(clamped),
            );
            let has_gt_after = full_text[clamped..].starts_with('>');
            let open_stack = unclosed_html_tags(&full_text[..prefix_start.saturating_sub(2)]);

            struct TagCand {
                tag: String,
                open_depth_rev: usize,
                score: MatchScore,
            }

            let mut seen: HashSet<String> = HashSet::new();
            let mut candidates: Vec<TagCand> = Vec::new();

            for (rev_idx, tag) in open_stack.iter().rev().enumerate() {
                if !seen.insert(tag.clone()) {
                    continue;
                }
                if let Some(score) = score_completion_match(tag, &prefix) {
                    candidates.push(TagCand {
                        tag: tag.clone(),
                        open_depth_rev: rev_idx,
                        score,
                    });
                }
            }
            for &tag in HTML_TAGS {
                if !seen.insert(tag.to_string()) {
                    continue;
                }
                if let Some(score) = score_completion_match(tag, &prefix) {
                    candidates.push(TagCand {
                        tag: tag.to_string(),
                        open_depth_rev: usize::MAX,
                        score,
                    });
                }
            }

            candidates.sort_by(|a, b| {
                (a.open_depth_rev == usize::MAX)
                    .cmp(&(b.open_depth_rev == usize::MAX))
                    .then_with(|| a.open_depth_rev.cmp(&b.open_depth_rev))
                    .then_with(|| a.score.tier.cmp(&b.score.tier))
                    .then_with(|| a.score.start_idx.cmp(&b.score.start_idx))
                    .then_with(|| a.tag.cmp(&b.tag))
            });

            candidates
                .into_iter()
                .take(MAX_FALLBACK_ITEMS)
                .map(|c| {
                    let insert = if has_gt_after {
                        c.tag.clone()
                    } else {
                        format!("{}>", c.tag)
                    };
                    CompletionItem {
                        label: if has_gt_after {
                            c.tag.clone()
                        } else {
                            format!("{}>", c.tag)
                        },
                        filter_text: Some(c.tag),
                        kind: Some(CompletionItemKind::PROPERTY),
                        detail: Some(if c.open_depth_rev != usize::MAX {
                            "close tag".to_string()
                        } else {
                            "tag".to_string()
                        }),
                        text_edit: Some(CompletionTextEdit::Edit(TextEdit {
                            range: replace_range,
                            new_text: insert,
                        })),
                        ..Default::default()
                    }
                })
                .collect()
        }
        HtmlContext::TagName {
            prefix_start,
            prefix,
        } => {
            let replace_range = LspRange::new(
                text.offset_to_position(prefix_start),
                text.offset_to_position(clamped),
            );
            let mut items = Vec::new();
            let mut seen: HashSet<String> = HashSet::new();

            if (prefix.is_empty() || prefix.starts_with('!'))
                && let Some(score) = score_completion_match("!DOCTYPE html", &prefix)
            {
                let _ = score;
                seen.insert("!DOCTYPE html".to_string());
                items.push((
                    0u8,
                    0usize,
                    0usize,
                    CompletionItem {
                        label: "!DOCTYPE html".to_string(),
                        kind: Some(CompletionItemKind::KEYWORD),
                        detail: Some("doctype".to_string()),
                        text_edit: Some(CompletionTextEdit::Edit(TextEdit {
                            range: replace_range,
                            new_text: "!DOCTYPE html>".to_string(),
                        })),
                        ..Default::default()
                    },
                ));
            }

            for (order, &tag) in HTML_TAGS.iter().enumerate() {
                if !seen.insert(tag.to_string()) {
                    continue;
                }
                if let Some(score) = score_completion_match(tag, &prefix) {
                    items.push((
                        score.tier,
                        score.start_idx,
                        order,
                        CompletionItem {
                            label: tag.to_string(),
                            kind: Some(CompletionItemKind::PROPERTY),
                            detail: Some(if is_html_void_tag(tag) {
                                "void tag".to_string()
                            } else {
                                "tag".to_string()
                            }),
                            text_edit: Some(CompletionTextEdit::Edit(TextEdit {
                                range: replace_range,
                                new_text: tag.to_string(),
                            })),
                            ..Default::default()
                        },
                    ));
                }
            }

            items.sort_by(|a, b| {
                a.0.cmp(&b.0)
                    .then_with(|| a.1.cmp(&b.1))
                    .then_with(|| a.2.cmp(&b.2))
            });
            items
                .into_iter()
                .take(MAX_FALLBACK_ITEMS)
                .map(|(_, _, _, item)| item)
                .collect()
        }
        HtmlContext::AttributeName {
            tag_name,
            prefix_start,
            prefix,
        } => {
            let replace_range = LspRange::new(
                text.offset_to_position(prefix_start),
                text.offset_to_position(clamped),
            );
            let has_eq_after = full_text[clamped..].trim_start().starts_with('=');

            struct AttrCand {
                name: &'static str,
                tag_specific: bool,
                order: usize,
                score: MatchScore,
            }

            let mut seen: HashSet<&'static str> = HashSet::new();
            let mut candidates: Vec<AttrCand> = Vec::new();
            for (order, &attr) in html_tag_attributes(&tag_name).iter().enumerate() {
                if !seen.insert(attr) {
                    continue;
                }
                if let Some(score) = score_completion_match(attr, &prefix) {
                    candidates.push(AttrCand {
                        name: attr,
                        tag_specific: true,
                        order,
                        score,
                    });
                }
            }
            for (order, &attr) in HTML_GLOBAL_ATTRIBUTES.iter().enumerate() {
                if !seen.insert(attr) {
                    continue;
                }
                if let Some(score) = score_completion_match(attr, &prefix) {
                    candidates.push(AttrCand {
                        name: attr,
                        tag_specific: false,
                        order,
                        score,
                    });
                }
            }

            candidates.sort_by(|a, b| {
                a.score
                    .tier
                    .cmp(&b.score.tier)
                    .then_with(|| b.tag_specific.cmp(&a.tag_specific))
                    .then_with(|| a.score.start_idx.cmp(&b.score.start_idx))
                    .then_with(|| a.order.cmp(&b.order))
            });

            let mut out: Vec<CompletionItem> = candidates
                .into_iter()
                .take(MAX_FALLBACK_ITEMS)
                .map(|c| {
                    let is_bool = is_html_boolean_attr(c.name);
                    if is_bool || has_eq_after {
                        CompletionItem {
                            label: c.name.to_string(),
                            kind: Some(CompletionItemKind::PROPERTY),
                            detail: Some("attribute".to_string()),
                            text_edit: Some(CompletionTextEdit::Edit(TextEdit {
                                range: replace_range,
                                new_text: c.name.to_string(),
                            })),
                            ..Default::default()
                        }
                    } else {
                        CompletionItem {
                            label: c.name.to_string(),
                            kind: Some(CompletionItemKind::PROPERTY),
                            detail: Some("attribute".to_string()),
                            insert_text_format: Some(InsertTextFormat::SNIPPET),
                            text_edit: Some(CompletionTextEdit::Edit(TextEdit {
                                range: replace_range,
                                new_text: format!("{}=\"$1\"$0", c.name),
                            })),
                            ..Default::default()
                        }
                    }
                })
                .collect();
            normalize_completion_items(&mut out, replace_range, snippets);
            out
        }
        HtmlContext::AttributeValue {
            tag_name,
            attr_name,
            prefix_start,
            prefix,
        } => {
            let replace_range = LspRange::new(
                text.offset_to_position(prefix_start),
                text.offset_to_position(clamped),
            );
            let values = html_attr_values(&tag_name, &attr_name);
            let mut out: Vec<(u8, usize, usize, CompletionItem)> = Vec::new();
            let mut seen: HashSet<String> = HashSet::new();

            for (order, &val) in values.iter().enumerate() {
                if !seen.insert(val.to_string()) {
                    continue;
                }
                if let Some(score) = score_completion_match(val, &prefix) {
                    out.push((
                        score.tier,
                        score.start_idx,
                        order,
                        CompletionItem {
                            label: val.to_string(),
                            kind: Some(CompletionItemKind::VALUE),
                            detail: Some("value".to_string()),
                            text_edit: Some(CompletionTextEdit::Edit(TextEdit {
                                range: replace_range,
                                new_text: val.to_string(),
                            })),
                            ..Default::default()
                        },
                    ));
                }
            }

            let active_word_range = active_word_range_for_lang(text, clamped, "html");
            let buffer_words = extract_buffer_word_map(&full_text, &active_word_range, "html");
            for (word, _) in buffer_words {
                if !seen.insert(word.clone()) {
                    continue;
                }
                if let Some(score) = score_completion_match(&word, &prefix) {
                    out.push((
                        score.tier,
                        score.start_idx,
                        usize::MAX,
                        CompletionItem {
                            label: word.clone(),
                            kind: Some(CompletionItemKind::TEXT),
                            detail: Some("buffer".to_string()),
                            text_edit: Some(CompletionTextEdit::Edit(TextEdit {
                                range: replace_range,
                                new_text: word,
                            })),
                            ..Default::default()
                        },
                    ));
                }
            }

            out.sort_by(|a, b| {
                a.0.cmp(&b.0)
                    .then_with(|| a.1.cmp(&b.1))
                    .then_with(|| a.2.cmp(&b.2))
            });
            out.into_iter()
                .take(MAX_FALLBACK_ITEMS)
                .map(|(_, _, _, item)| item)
                .collect()
        }
        HtmlContext::TextContent => {
            if clamped > 0 && full_text[..clamped].ends_with('/') {
                return Vec::new();
            }
            let prefix_range = prefix_range_for_lang(text, clamped, "html");
            let prefix = text.slice(prefix_range.clone()).to_string();
            let replace_range = LspRange::new(
                text.offset_to_position(prefix_range.start.min(text.len())),
                text.offset_to_position(prefix_range.end.min(text.len())),
            );
            let active_word_range = active_word_range_for_lang(text, clamped, "html");
            let buffer_words = extract_buffer_word_map(&full_text, &active_word_range, "html");
            let mut candidates: Vec<(MatchScore, usize, String)> = buffer_words
                .into_iter()
                .filter_map(|(word, count)| {
                    score_completion_match(&word, &prefix).map(|score| (score, count, word))
                })
                .collect();
            candidates.sort_by(|a, b| {
                a.0.tier
                    .cmp(&b.0.tier)
                    .then_with(|| a.0.case_mismatch.cmp(&b.0.case_mismatch))
                    .then_with(|| a.0.start_idx.cmp(&b.0.start_idx))
                    .then_with(|| b.1.cmp(&a.1))
                    .then_with(|| a.2.len().cmp(&b.2.len()))
                    .then_with(|| a.2.cmp(&b.2))
            });
            candidates
                .into_iter()
                .take(MAX_FALLBACK_ITEMS)
                .map(|(_, _, word)| CompletionItem {
                    label: word.clone(),
                    kind: Some(CompletionItemKind::TEXT),
                    detail: Some("buffer".to_string()),
                    text_edit: Some(CompletionTextEdit::Edit(TextEdit {
                        range: replace_range,
                        new_text: word,
                    })),
                    ..Default::default()
                })
                .collect()
        }
    }
}

const HTML_TAGS: &[&str] = &[
    "div",
    "span",
    "p",
    "a",
    "button",
    "input",
    "form",
    "label",
    "section",
    "header",
    "footer",
    "main",
    "nav",
    "article",
    "aside",
    "h1",
    "h2",
    "h3",
    "h4",
    "h5",
    "h6",
    "ul",
    "ol",
    "li",
    "img",
    "br",
    "hr",
    "table",
    "thead",
    "tbody",
    "tfoot",
    "tr",
    "td",
    "th",
    "select",
    "option",
    "optgroup",
    "textarea",
    "script",
    "style",
    "link",
    "meta",
    "title",
    "head",
    "body",
    "html",
    "strong",
    "em",
    "small",
    "code",
    "pre",
    "blockquote",
    "figure",
    "figcaption",
    "video",
    "audio",
    "source",
    "picture",
    "canvas",
    "svg",
    "path",
    "iframe",
    "fieldset",
    "legend",
    "details",
    "summary",
    "dialog",
    "template",
    "slot",
    "progress",
    "meter",
    "time",
    "mark",
    "abbr",
    "dl",
    "dt",
    "dd",
    "caption",
    "colgroup",
    "col",
    "noscript",
    "base",
    "object",
    "embed",
    "track",
    "wbr",
    "b",
    "i",
    "u",
    "s",
    "sub",
    "sup",
    "del",
    "ins",
    "kbd",
    "samp",
    "var",
    "output",
    "datalist",
    "hgroup",
    "search",
    "area",
    "param",
];

const HTML_GLOBAL_ATTRIBUTES: &[&str] = &[
    "id",
    "class",
    "style",
    "title",
    "hidden",
    "tabindex",
    "role",
    "lang",
    "dir",
    "draggable",
    "contenteditable",
    "spellcheck",
    "autofocus",
    "slot",
    "aria-label",
    "aria-labelledby",
    "aria-hidden",
    "aria-expanded",
    "aria-controls",
    "data-",
];

fn html_tag_attributes(tag: &str) -> &'static [&'static str] {
    match tag {
        "a" | "area" => &["href", "target", "rel", "download", "hreflang", "type"],
        "img" => &[
            "src", "alt", "width", "height", "loading", "decoding", "srcset", "sizes",
        ],
        "input" => &[
            "type",
            "name",
            "value",
            "placeholder",
            "required",
            "disabled",
            "readonly",
            "checked",
            "min",
            "max",
            "step",
            "pattern",
            "autocomplete",
            "accept",
            "multiple",
        ],
        "button" => &[
            "type",
            "disabled",
            "name",
            "value",
            "form",
            "formaction",
            "formmethod",
        ],
        "form" => &[
            "action",
            "method",
            "enctype",
            "novalidate",
            "autocomplete",
            "target",
        ],
        "label" => &["for", "form"],
        "select" => &["name", "multiple", "required", "disabled", "size"],
        "option" => &["value", "selected", "disabled", "label"],
        "textarea" => &[
            "name",
            "rows",
            "cols",
            "placeholder",
            "required",
            "disabled",
            "readonly",
            "maxlength",
        ],
        "link" => &["rel", "href", "type", "media", "crossorigin", "as"],
        "meta" => &["charset", "name", "content", "http-equiv", "property"],
        "script" => &[
            "src",
            "type",
            "defer",
            "async",
            "module",
            "crossorigin",
            "integrity",
        ],
        "style" => &["media", "type"],
        "iframe" => &[
            "src",
            "title",
            "width",
            "height",
            "loading",
            "sandbox",
            "allow",
            "allowfullscreen",
        ],
        "video" | "audio" => &[
            "src", "controls", "autoplay", "loop", "muted", "preload", "poster", "width", "height",
        ],
        "source" => &["src", "srcset", "type", "media", "sizes"],
        "td" | "th" => &["colspan", "rowspan", "scope", "headers"],
        "html" => &["lang", "dir"],
        _ => &[],
    }
}

fn is_html_boolean_attr(attr: &str) -> bool {
    matches!(
        attr,
        "hidden"
            | "disabled"
            | "readonly"
            | "required"
            | "checked"
            | "selected"
            | "multiple"
            | "autofocus"
            | "novalidate"
            | "defer"
            | "async"
            | "controls"
            | "autoplay"
            | "loop"
            | "muted"
            | "allowfullscreen"
            | "open"
    )
}

fn html_attr_values(tag: &str, attr: &str) -> &'static [&'static str] {
    match (tag, attr) {
        ("input", "type") => &[
            "text", "email", "password", "number", "checkbox", "radio", "submit", "button", "file",
            "hidden", "search", "tel", "url", "date", "time", "color", "range",
        ],
        ("button", "type") => &["button", "submit", "reset"],
        ("form", "method") => &["get", "post", "dialog"],
        ("form", "enctype") => &[
            "application/x-www-form-urlencoded",
            "multipart/form-data",
            "text/plain",
        ],
        ("a", "target") | ("form", "target") => &["_blank", "_self", "_parent", "_top"],
        ("a", "rel") => &["noopener", "noreferrer", "nofollow"],
        ("link", "rel") => &[
            "stylesheet",
            "icon",
            "preconnect",
            "preload",
            "canonical",
            "manifest",
        ],
        ("script", "type") => &["module", "text/javascript", "importmap"],
        ("img", "loading") | ("iframe", "loading") => &["lazy", "eager"],
        ("meta", "charset") => &["UTF-8"],
        ("meta", "name") => &["viewport", "description", "theme-color", "robots"],
        (_, "dir") => &["ltr", "rtl", "auto"],
        (_, "aria-hidden") => &["true", "false"],
        _ => &[],
    }
}

/// Language keywords for local fallback completions across all supported editor languages.
pub fn language_keywords(language: &str) -> &'static [&'static str] {
    match language {
        "rust" => &[
            "as",
            "async",
            "await",
            "break",
            "const",
            "continue",
            "crate",
            "dyn",
            "else",
            "enum",
            "extern",
            "false",
            "fn",
            "for",
            "if",
            "impl",
            "in",
            "let",
            "loop",
            "match",
            "mod",
            "move",
            "mut",
            "pub",
            "ref",
            "return",
            "self",
            "Self",
            "static",
            "struct",
            "super",
            "trait",
            "true",
            "type",
            "unsafe",
            "use",
            "where",
            "while",
            "Option",
            "Result",
            "Some",
            "None",
            "Ok",
            "Err",
            "Vec",
            "String",
            "println!",
            "format!",
            "derive",
            "pub(crate)",
            "pub(super)",
        ],
        "python" => &[
            "False",
            "None",
            "True",
            "and",
            "as",
            "assert",
            "async",
            "await",
            "break",
            "class",
            "continue",
            "def",
            "del",
            "elif",
            "else",
            "except",
            "finally",
            "for",
            "from",
            "global",
            "if",
            "import",
            "in",
            "is",
            "lambda",
            "nonlocal",
            "not",
            "or",
            "pass",
            "raise",
            "return",
            "try",
            "while",
            "with",
            "yield",
            "print",
            "len",
            "range",
            "self",
            "isinstance",
            "enumerate",
        ],
        "typescript" | "javascript" => &[
            "async",
            "await",
            "break",
            "case",
            "catch",
            "class",
            "const",
            "continue",
            "debugger",
            "default",
            "delete",
            "do",
            "else",
            "enum",
            "export",
            "extends",
            "false",
            "finally",
            "for",
            "function",
            "if",
            "implements",
            "import",
            "in",
            "instanceof",
            "interface",
            "let",
            "new",
            "null",
            "of",
            "package",
            "private",
            "protected",
            "public",
            "readonly",
            "return",
            "static",
            "super",
            "switch",
            "this",
            "throw",
            "true",
            "try",
            "type",
            "typeof",
            "undefined",
            "var",
            "void",
            "while",
            "yield",
            "console",
            "Promise",
            "Record",
        ],
        "c" | "cpp" => &[
            "auto",
            "break",
            "case",
            "char",
            "class",
            "const",
            "constexpr",
            "continue",
            "default",
            "delete",
            "do",
            "double",
            "else",
            "enum",
            "explicit",
            "extern",
            "false",
            "float",
            "for",
            "friend",
            "if",
            "inline",
            "int",
            "long",
            "namespace",
            "new",
            "noexcept",
            "nullptr",
            "operator",
            "override",
            "private",
            "protected",
            "public",
            "return",
            "short",
            "signed",
            "sizeof",
            "static",
            "struct",
            "switch",
            "template",
            "this",
            "throw",
            "true",
            "try",
            "typedef",
            "typename",
            "union",
            "unsigned",
            "using",
            "virtual",
            "void",
            "volatile",
            "while",
        ],
        "go" => &[
            "break",
            "case",
            "chan",
            "const",
            "continue",
            "default",
            "defer",
            "else",
            "fallthrough",
            "false",
            "for",
            "func",
            "go",
            "goto",
            "if",
            "import",
            "interface",
            "map",
            "nil",
            "package",
            "range",
            "return",
            "select",
            "struct",
            "switch",
            "true",
            "type",
            "var",
            "fmt",
            "err",
            "error",
            "string",
            "int",
            "bool",
        ],
        "java" => &[
            "abstract",
            "assert",
            "boolean",
            "break",
            "byte",
            "case",
            "catch",
            "char",
            "class",
            "const",
            "continue",
            "default",
            "do",
            "double",
            "else",
            "enum",
            "extends",
            "false",
            "final",
            "finally",
            "float",
            "for",
            "if",
            "implements",
            "import",
            "instanceof",
            "int",
            "interface",
            "long",
            "new",
            "null",
            "package",
            "private",
            "protected",
            "public",
            "return",
            "short",
            "static",
            "super",
            "switch",
            "this",
            "throw",
            "throws",
            "true",
            "try",
            "void",
            "while",
            "String",
        ],
        "bash" => &[
            "case", "do", "done", "elif", "else", "esac", "export", "fi", "for", "function", "if",
            "in", "local", "readonly", "return", "select", "then", "until", "while", "echo",
            "exit", "source", "true", "false",
        ],
        "powershell" => &[
            "begin", "break", "catch", "class", "continue", "do", "else", "elseif", "end", "enum",
            "exit", "filter", "finally", "for", "foreach", "function", "if", "in", "param",
            "process", "return", "switch", "throw", "try", "until", "while", "true", "false",
            "null",
        ],
        "sql" => &[
            "SELECT", "FROM", "WHERE", "INSERT", "INTO", "VALUES", "UPDATE", "SET", "DELETE",
            "CREATE", "TABLE", "ALTER", "DROP", "JOIN", "INNER", "LEFT", "RIGHT", "ON", "GROUP",
            "BY", "ORDER", "HAVING", "LIMIT", "OFFSET", "AS", "AND", "OR", "NOT", "NULL", "IS",
            "IN", "EXISTS", "DISTINCT", "COUNT", "PRIMARY", "KEY",
        ],
        "json" => &["true", "false", "null"],
        "toml" => &[
            "true",
            "false",
            "package",
            "dependencies",
            "workspace",
            "version",
            "name",
        ],
        "yaml" => &[
            "true", "false", "null", "yes", "no", "name", "version", "steps", "jobs",
        ],
        "html" => HTML_TAGS,
        "css" | "scss" => &[
            "display",
            "flex",
            "grid",
            "block",
            "inline-block",
            "inline-flex",
            "none",
            "position",
            "relative",
            "absolute",
            "fixed",
            "sticky",
            "width",
            "height",
            "min-width",
            "max-width",
            "min-height",
            "max-height",
            "margin",
            "padding",
            "border",
            "border-radius",
            "background",
            "background-color",
            "color",
            "font-family",
            "font-size",
            "font-weight",
            "line-height",
            "text-align",
            "justify-content",
            "align-items",
            "flex-direction",
            "flex-wrap",
            "gap",
            "overflow",
            "z-index",
            "opacity",
            "cursor",
            "transition",
            "transform",
            "box-shadow",
            "important",
        ],
        "markdown" => &["TODO", "NOTE", "IMPORTANT", "WARNING", "CAUTION", "TIP"],
        _ => &[],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fallback_ranks_buffer_words_and_keywords_and_excludes_cursor_token() {
        let src = "let alpha_value = 1;\nlet alpha_other = 2;\nalph";
        let rope = Rope::from(src);
        let items = local_fallback_completions(&rope, src.len(), "rust");
        let labels: Vec<&str> = items.iter().map(|i| i.label.as_str()).collect();
        assert!(labels.contains(&"alpha_value"));
        assert!(labels.contains(&"alpha_other"));
        assert!(!labels.contains(&"alph"));
    }

    #[test]
    fn fallback_includes_language_keywords_for_non_lsp_languages() {
        let src = "fu";
        let rope = Rope::from(src);
        let items = local_fallback_completions(&rope, src.len(), "go");
        assert!(items.iter().any(|i| i.label == "func"));

        let toml_src = "tr";
        let toml_rope = Rope::from(toml_src);
        let toml_items = local_fallback_completions(&toml_rope, toml_src.len(), "toml");
        assert!(toml_items.iter().any(|i| i.label == "true"));
    }

    #[test]
    fn score_completion_match_rejects_unrelated_subsequences_and_ranks_tiers() {
        // Unrelated items from rust-analyzer when typing "us" must be rejected.
        assert_eq!(score_completion_match("pub(super)", "us"), None);
        assert_eq!(score_completion_match("struct", "us"), None);
        assert_eq!(score_completion_match("trait", "us"), None);
        assert_eq!(score_completion_match("union", "us"), None);
        assert_eq!(score_completion_match("enum", "us"), None);

        // "use" and "unsafe" match cleanly, with "use" (prefix) beating "unsafe".
        let s_use = score_completion_match("use", "us").expect("use matches us");
        assert_eq!(s_use.tier, 1);
        assert_eq!(s_use.ranges, vec![0..2]);

        // Acronyms / word-boundary jumps work.
        let s_mfb = score_completion_match("MAX_FILE_BYTES", "mfb").expect("acronym");
        assert_eq!(s_mfb.tier, 5);
        assert_eq!(s_mfb.ranges, vec![0..1, 4..5, 9..10]);

        let s_hc = score_completion_match("handleClick", "hc").expect("camelCase acronym");
        assert_eq!(s_hc.tier, 5);
        assert_eq!(s_hc.ranges, vec![0..1, 6..7]);

        // Single-char mid-word substring is rejected; 2-char contiguous mid-word is tier 6.
        assert_eq!(score_completion_match("alpha", "p"), None);
        let s_mid = score_completion_match("alpha", "ph").expect("2-char mid-word");
        assert_eq!(s_mid.tier, 6);
    }

    #[test]
    fn filter_and_rank_lsp_items_filters_noise_and_merges_buffer_constants() {
        let src = "pub const MAX_FILE_BYTES: u64 = 1_048_576;\nus";
        let rope = Rope::from(src);
        let raw = vec![
            CompletionItem {
                label: "pub(crate)".into(),
                ..Default::default()
            },
            CompletionItem {
                label: "pub(super)".into(),
                ..Default::default()
            },
            CompletionItem {
                label: "struct".into(),
                ..Default::default()
            },
            CompletionItem {
                label: "trait".into(),
                ..Default::default()
            },
            CompletionItem {
                label: "union".into(),
                ..Default::default()
            },
            CompletionItem {
                label: "use".into(),
                ..Default::default()
            },
            CompletionItem {
                label: "unsafe".into(),
                ..Default::default()
            },
        ];
        let (ranked, _) = filter_and_rank_lsp_items(raw, &rope, src.len(), "rust");
        let labels: Vec<&str> = ranked.iter().map(|i| i.label.as_str()).collect();
        assert_eq!(labels, vec!["use"]);

        // Now type MAX_FIL when LSP returns unrelated items: buffer constant must appear!
        let src2 = "pub const MAX_FILE_BYTES: u64 = 1_048_576;\nMAX_FIL";
        let rope2 = Rope::from(src2);
        let raw2 = vec![CompletionItem {
            label: "pub(crate)".into(),
            ..Default::default()
        }];
        let (ranked2, lsp_indices) = filter_and_rank_lsp_items(raw2, &rope2, src2.len(), "rust");
        assert_eq!(ranked2.len(), 1);
        assert_eq!(ranked2[0].label, "MAX_FILE_BYTES");
        assert!(lsp_indices.is_empty());
    }

    #[test]
    fn filter_and_rank_lsp_items_skips_buffer_words_on_member_access() {
        let src = "let helper_var = 1;\nobj.he";
        let rope = Rope::from(src);
        let raw = vec![CompletionItem {
            label: "hello_method".into(),
            ..Default::default()
        }];
        let (ranked, lsp_indices) = filter_and_rank_lsp_items(raw, &rope, src.len(), "rust");
        let labels: Vec<&str> = ranked.iter().map(|i| i.label.as_str()).collect();
        assert_eq!(labels, vec!["hello_method"]);
        assert_eq!(lsp_indices, vec![0]);
    }

    #[test]
    fn fallback_ranks_more_frequent_buffer_words_first() {
        let src =
            "let rare_item = 1;\nlet hot_item = 2;\nlet hot_item = 3;\nlet hot_item = 4;\nitem";
        let rope = Rope::from(src);
        let items = local_fallback_completions(&rope, src.len(), "rust");
        assert_eq!(items[0].label, "hot_item");
        assert_eq!(items[1].label, "rare_item");
    }

    #[test]
    fn html_context_completions_suggest_tags_attributes_values_and_closing_tags() {
        let tag_src = "<d";
        let tag_items = local_fallback_completions(&Rope::from(tag_src), tag_src.len(), "html");
        assert!(tag_items.iter().any(|i| i.label == "div"));
        assert!(!tag_items.iter().any(|i| i.label == "disabled"));

        let attr_src = "<a hre";
        let attr_items = local_fallback_completions(&Rope::from(attr_src), attr_src.len(), "html");
        assert_eq!(attr_items[0].label, "href");
        assert_eq!(
            attr_items[0].text_edit.as_ref().map(|e| match e {
                CompletionTextEdit::Edit(te) => te.new_text.as_str(),
                CompletionTextEdit::InsertAndReplace(te) => te.new_text.as_str(),
            }),
            Some("href=\"\"")
        );

        let val_src = "<input type=\"pass";
        let val_items = local_fallback_completions(&Rope::from(val_src), val_src.len(), "html");
        assert_eq!(val_items[0].label, "password");

        let close_src = "<div><section>hi</";
        let close_items =
            local_fallback_completions(&Rope::from(close_src), close_src.len(), "html");
        assert_eq!(close_items[0].label, "section>");
        assert_eq!(close_items[1].label, "div>");
    }

    #[test]
    fn css_hyphenated_identifiers_set_full_prefix_replace_range() {
        let src = "body { font-si";
        let rope = Rope::from(src);
        let items = local_fallback_completions(&rope, src.len(), "css");
        assert_eq!(items[0].label, "font-size");
        let Some(CompletionTextEdit::Edit(edit)) = &items[0].text_edit else {
            panic!("expected text_edit");
        };
        assert_eq!(edit.range.start.character, 7);
        assert_eq!(edit.range.end.character, 14);
    }
}
