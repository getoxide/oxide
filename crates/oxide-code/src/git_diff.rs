//! Pure line-level Git diff hunk computation, navigation, peek formatting, and
//! single-hunk revert edits with no I/O or UI dependencies.

use crate::editing::TextEdit;
use crate::indentation::LineEnding;

/// Classification of a single contiguous diff hunk against the baseline (`HEAD`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiffHunkKind {
    /// New lines were inserted that do not exist in the baseline.
    Added,
    /// Existing baseline lines were replaced with different lines.
    Modified,
    /// Baseline lines were removed with no replacement lines.
    Deleted,
}

/// A contiguous change hunk between the baseline (`HEAD`) and the working buffer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiffHunk {
    pub kind: DiffHunkKind,
    /// 0-based starting line index in the baseline text.
    pub old_start: usize,
    /// Original baseline lines (without trailing `\r` or `\n`).
    pub old_lines: Vec<String>,
    /// 0-based starting line index in the current buffer.
    ///
    /// For [`DiffHunkKind::Deleted`], this is the insertion boundary line in the
    /// current buffer (where the removed lines used to sit; `0` if deleted from
    /// the top of the file, `current_lines.len()` if deleted from the end).
    pub new_start: usize,
    /// Current buffer lines covered by the hunk (empty for [`DiffHunkKind::Deleted`]).
    pub new_lines: Vec<String>,
}

impl DiffHunk {
    /// 0-based exclusive end line in the current buffer (equals `new_start` for deletions).
    pub fn new_end(&self) -> usize {
        self.new_start.saturating_add(self.new_lines.len())
    }

    /// Short human-readable label for the inline diff peek header.
    pub fn kind_label(&self) -> &'static str {
        match self.kind {
            DiffHunkKind::Added => "Added",
            DiffHunkKind::Modified => "Modified",
            DiffHunkKind::Deleted => "Deleted",
        }
    }
}

/// Edit-count budget for the divide-and-conquer diff. Boundary-search work grows with
/// the square of the edit count `D`, so a region needing more than twice this many
/// edits (two very different large files) is hunked whole instead of chased exactly.
const MAX_DIFF_EDITS: usize = 2048;

/// Splits text into logical lines without trailing `\r` or `\n`.
///
/// An empty string yields an empty `Vec`. A trailing newline does not produce a
/// phantom empty line at the end, matching `git diff`.
pub fn split_lines(text: &str) -> Vec<&str> {
    if text.is_empty() {
        return Vec::new();
    }
    text.split('\n')
        .map(|line| line.strip_suffix('\r').unwrap_or(line))
        .collect::<Vec<_>>()
        .tap_trim_trailing_empty(text.ends_with('\n'))
}

trait TrimTrailingEmpty<'a> {
    fn tap_trim_trailing_empty(self, ended_with_newline: bool) -> Vec<&'a str>;
}

impl<'a> TrimTrailingEmpty<'a> for Vec<&'a str> {
    fn tap_trim_trailing_empty(mut self, ended_with_newline: bool) -> Vec<&'a str> {
        if ended_with_newline && self.last().is_some_and(|s| s.is_empty()) {
            self.pop();
        }
        self
    }
}

/// Computes diff hunks between an optional `HEAD` baseline and `current` buffer text.
///
/// Line endings (`LF` vs `CRLF`) are normalized during comparison so a working copy
/// with different line endings does not mark unchanged lines as modified.
/// When `baseline` is `None` (untracked or newly added file), all lines of `current`
/// form a single [`DiffHunkKind::Added`] hunk.
pub fn compute_diff_hunks(baseline: Option<&str>, current: &str) -> Vec<DiffHunk> {
    let cur_lines = split_lines(current);
    let Some(base_text) = baseline else {
        if cur_lines.is_empty() {
            return Vec::new();
        }
        return vec![DiffHunk {
            kind: DiffHunkKind::Added,
            old_start: 0,
            old_lines: Vec::new(),
            new_start: 0,
            new_lines: cur_lines.into_iter().map(str::to_owned).collect(),
        }];
    };

    let old_lines = split_lines(base_text);
    if old_lines == cur_lines {
        return Vec::new();
    }

    // Trim common prefix and suffix to shrink the diff core dramatically.
    let mut prefix = 0;
    let min_len = old_lines.len().min(cur_lines.len());
    while prefix < min_len && old_lines[prefix] == cur_lines[prefix] {
        prefix += 1;
    }

    let mut suffix = 0;
    let max_suffix = min_len - prefix;
    while suffix < max_suffix
        && old_lines[old_lines.len() - 1 - suffix] == cur_lines[cur_lines.len() - 1 - suffix]
    {
        suffix += 1;
    }

    let old_mid = &old_lines[prefix..old_lines.len() - suffix];
    let cur_mid = &cur_lines[prefix..cur_lines.len() - suffix];

    if old_mid.is_empty() && cur_mid.is_empty() {
        return Vec::new();
    }

    // Fast path for pure insert or pure delete.
    if old_mid.is_empty() || cur_mid.is_empty() {
        return vec![make_hunk(prefix, old_mid, prefix, cur_mid)];
    }

    // Emit contiguous change runs separated by the equal lines the edit script keeps.
    let mut script = Vec::new();
    myers_script(
        old_mid,
        cur_mid,
        0,
        old_mid.len(),
        0,
        cur_mid.len(),
        &mut script,
    );

    let mut hunks = Vec::new();
    let mut hunk_old_start: Option<usize> = None;
    let mut hunk_new_start: Option<usize> = None;
    let mut hunk_old: Vec<&str> = Vec::new();
    let mut hunk_new: Vec<&str> = Vec::new();
    let mut oi = prefix;
    let mut ni = prefix;

    for op in &script {
        match *op {
            ScriptOp::Keep => {
                if let (Some(old_start), Some(new_start)) =
                    (hunk_old_start.take(), hunk_new_start.take())
                {
                    hunks.push(make_hunk(old_start, &hunk_old, new_start, &hunk_new));
                    hunk_old.clear();
                    hunk_new.clear();
                }
                oi += 1;
                ni += 1;
            }
            ScriptOp::Delete => {
                hunk_old_start.get_or_insert(oi);
                hunk_new_start.get_or_insert(ni);
                hunk_old.push(old_mid[oi - prefix]);
                oi += 1;
            }
            ScriptOp::Insert => {
                hunk_old_start.get_or_insert(oi);
                hunk_new_start.get_or_insert(ni);
                hunk_new.push(cur_mid[ni - prefix]);
                ni += 1;
            }
        }
    }
    if let (Some(old_start), Some(new_start)) = (hunk_old_start, hunk_new_start) {
        hunks.push(make_hunk(old_start, &hunk_old, new_start, &hunk_new));
    }

    hunks
}

/// One step of an edit script produced by [`myers_script`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ScriptOp {
    /// Lines match on both sides.
    Keep,
    /// A baseline line is absent from the current buffer.
    Delete,
    /// A current line is absent from the baseline.
    Insert,
}

/// Region of the two line sequences still to be diffed, addressed by offsets.
#[derive(Debug, Clone, Copy)]
struct Region {
    old_lo: usize,
    old_hi: usize,
    new_lo: usize,
    new_hi: usize,
}

/// A unit of work for the edit-script walk.
enum Task {
    /// Diff a region of both sequences.
    Region(Region),
    /// Emit `count` equal-line steps.
    Keeps(usize),
}

/// Appends a minimal edit script for `old[old_lo..old_hi]` vs `new[new_lo..new_hi]`
/// to `script`.
///
/// Uses the linear-space Myers divide-and-conquer: equal leading and trailing lines
/// are peeled off and the remaining region is split at a middle snake, so cost stays
/// `O((M + N) * D)` for edit count `D` with no `M * N` table. The walk is an explicit
/// stack rather than recursion because split depth grows with `D`.
fn myers_script(
    old: &[&str],
    new: &[&str],
    old_lo: usize,
    old_hi: usize,
    new_lo: usize,
    new_hi: usize,
    script: &mut Vec<ScriptOp>,
) {
    let mut pending = vec![Task::Region(Region {
        old_lo,
        old_hi,
        new_lo,
        new_hi,
    })];

    while let Some(task) = pending.pop() {
        match task {
            Task::Keeps(count) => push_ops(script, ScriptOp::Keep, count),
            Task::Region(mut region) => {
                let trim = trim_region(old, new, &mut region, script);
                let keeps = trim.keeps;
                match trim.kind {
                    TrimKind::Empty => push_ops(script, ScriptOp::Keep, keeps),
                    TrimKind::InsertOnly => {
                        push_ops(script, ScriptOp::Insert, region.new_hi - region.new_lo);
                        push_ops(script, ScriptOp::Keep, keeps);
                    }
                    TrimKind::DeleteOnly => {
                        push_ops(script, ScriptOp::Delete, region.old_hi - region.old_lo);
                        push_ops(script, ScriptOp::Keep, keeps);
                    }
                    TrimKind::Core => {
                        // A split at either region corner would not shrink the region, so
                        // treat it as no split. Neither corner is reachable for a region
                        // whose first and last lines already differ.
                        let split = middle_snake(old, new, region).filter(|&(x, y)| {
                            (x, y) != (region.old_lo, region.new_lo)
                                && (x, y) != (region.old_hi, region.new_hi)
                        });
                        match split {
                            Some((split_old, split_new)) => {
                                // Push the trailing matches, then the tail, then the head,
                                // so the walk emits head first and keeps last.
                                if trim.keeps > 0 {
                                    pending.push(Task::Keeps(trim.keeps));
                                }
                                pending.push(Task::Region(Region {
                                    old_lo: split_old,
                                    old_hi: region.old_hi,
                                    new_lo: split_new,
                                    new_hi: region.new_hi,
                                }));
                                pending.push(Task::Region(Region {
                                    old_lo: region.old_lo,
                                    old_hi: split_old,
                                    new_lo: region.new_lo,
                                    new_hi: split_new,
                                }));
                            }
                            None => {
                                // Region needs more edits than we chase: hunk it whole.
                                push_ops(script, ScriptOp::Delete, region.old_hi - region.old_lo);
                                push_ops(script, ScriptOp::Insert, region.new_hi - region.new_lo);
                            }
                        }
                    }
                }
            }
        }
    }
}

/// What a region looks like once its equal leading and trailing lines are removed.
struct Trim {
    kind: TrimKind,
    /// Equal lines trimmed from the region's end, emitted after the region's core.
    keeps: usize,
}

enum TrimKind {
    /// Nothing left on either side.
    Empty,
    /// Only current lines remain.
    InsertOnly,
    /// Only baseline lines remain.
    DeleteOnly,
    /// Both sides start and end with differing lines.
    Core,
}

/// Drops the equal leading and trailing lines of a region in place, recording the
/// leading matches as [`ScriptOp::Keep`] steps.
fn trim_region(
    old: &[&str],
    new: &[&str],
    region: &mut Region,
    script: &mut Vec<ScriptOp>,
) -> Trim {
    let mut old_hi = region.old_hi;
    let mut new_hi = region.new_hi;
    let mut old_lo = region.old_lo;
    let mut new_lo = region.new_lo;

    while old_lo < old_hi && new_lo < new_hi && old[old_lo] == new[new_lo] {
        script.push(ScriptOp::Keep);
        old_lo += 1;
        new_lo += 1;
    }
    let mut keeps = 0;
    while old_lo < old_hi && new_lo < new_hi && old[old_hi - 1] == new[new_hi - 1] {
        old_hi -= 1;
        new_hi -= 1;
        keeps += 1;
    }

    region.old_lo = old_lo;
    region.old_hi = old_hi;
    region.new_lo = new_lo;
    region.new_hi = new_hi;

    let kind = match (old_hi > old_lo, new_hi > new_lo) {
        (false, false) => TrimKind::Empty,
        (false, true) => TrimKind::InsertOnly,
        (true, false) => TrimKind::DeleteOnly,
        (true, true) => TrimKind::Core,
    };
    Trim { kind, keeps }
}

fn push_ops(script: &mut Vec<ScriptOp>, op: ScriptOp, count: usize) {
    script.resize(script.len() + count, op);
}

/// Returns a split point `(old_index, new_index)` for a trimmed core region such that
/// both halves lie on a shortest edit path, or `None` when the region needs more edits
/// than [`MAX_DIFF_EDITS`].
///
/// Walks a forward boundary search from the region start and a backward one from the
/// region end until the forward boundary reaches past the backward one on a diagonal.
/// That crossing sits on a minimal edit path, and because it is near the path's middle
/// the recursion stays `O(D)` deep.
fn middle_snake(old: &[&str], new: &[&str], region: Region) -> Option<(usize, usize)> {
    let m = region.old_hi - region.old_lo;
    let n = region.new_hi - region.new_lo;
    if m == 0 || n == 0 {
        return None;
    }
    // `m - n` has the same parity as the edit count, so both boundaries meet on the
    // same step when it is even and one step apart when it is odd.
    let delta = m as isize - n as isize;
    let max_d = ((m + n) / 2 + 1).min(MAX_DIFF_EDITS);
    let pairs: &[(bool, bool)] = if delta % 2 != 0 {
        &ODD_MEET
    } else {
        &EVEN_MEET
    };

    let mut forward = Boundary::new(old, new, region, delta, false);
    let mut backward = Boundary::new(old, new, region, delta, true);

    for d in 0..=max_d {
        forward.advance();
        backward.advance();

        for &(forward_prev, backward_prev) in pairs {
            // There is no frontier from before the first step.
            if d == 0 && (forward_prev || backward_prev) {
                continue;
            }
            if let Some(point) = overlap_point(&forward, forward_prev, &backward, backward_prev, d)
            {
                return Some(point);
            }
        }
    }
    None
}

/// Frontier distances to compare after each step: boundaries meet on the same step for
/// an even edit count and one step apart for an odd one.
const EVEN_MEET: [(bool, bool); 1] = [(false, false)];
const ODD_MEET: [(bool, bool); 3] = [(false, false), (false, true), (true, false)];

/// First line where the two boundary searches cross, as `(old_index, new_index)`.
fn overlap_point(
    forward: &Boundary,
    forward_prev: bool,
    backward: &Boundary,
    backward_prev: bool,
    distance: usize,
) -> Option<(usize, usize)> {
    let span = if forward_prev { distance - 1 } else { distance } as isize;

    // A boundary at distance `d` covers diagonals `k = x - y` with `k ≡ d (mod 2)`.
    let mut k = -span;
    while k <= span {
        if let (Some(f), Some(b)) = (
            forward.range(k, forward_prev),
            backward.range(k, backward_prev),
        ) {
            // The forward boundary has reached past the backward boundary on this
            // diagonal, so the two minimal paths cross here.
            if f.1 >= b.0 {
                let new_index = forward.new_lo as isize + (f.1 - forward.old_lo) as isize - k;
                return Some((f.1, new_index as usize));
            }
        }
        k += 2;
    }
    None
}

/// One direction of the Myers boundary search over a region.
struct Boundary<'a> {
    old: &'a [&'a str],
    new: &'a [&'a str],
    old_lo: usize,
    old_hi: usize,
    new_lo: usize,
    new_hi: usize,
    /// Region length difference `m - n`, mapping diagonals between the two directions.
    delta: isize,
    /// Walks reversed lines from the region end instead of forward from its start.
    reverse: bool,
    /// Edit count of the frontier [`Boundary::advance`] computes next; `advance` then
    /// increments it, so it trails the frontier it just built by one.
    distance: usize,
    /// Offset that turns a diagonal into an array index.
    offset: isize,
    /// Furthest line reached per diagonal, `None` when the diagonal is unreachable.
    furthest: Vec<Option<usize>>,
    /// Where each diagonal was entered, before following the snake.
    landing: Vec<Option<usize>>,
    /// Frontier from the previous edit count.
    prev_furthest: Vec<Option<usize>>,
    prev_landing: Vec<Option<usize>>,
}

impl<'a> Boundary<'a> {
    fn new(
        old: &'a [&'a str],
        new: &'a [&'a str],
        region: Region,
        delta: isize,
        reverse: bool,
    ) -> Self {
        let span = ((region.old_hi - region.old_lo) + (region.new_hi - region.new_lo)) / 2 + 1;
        let size = 2 * span + 3;
        Self {
            old,
            new,
            old_lo: region.old_lo,
            old_hi: region.old_hi,
            new_lo: region.new_lo,
            new_hi: region.new_hi,
            delta,
            reverse,
            distance: 0,
            offset: span as isize + 1,
            furthest: vec![None; size],
            landing: vec![None; size],
            prev_furthest: vec![None; size],
            prev_landing: vec![None; size],
        }
    }

    /// Runs one more edit step, moving the current frontier into the previous slot.
    fn advance(&mut self) {
        std::mem::swap(&mut self.prev_furthest, &mut self.furthest);
        std::mem::swap(&mut self.prev_landing, &mut self.landing);

        if self.distance == 0 {
            // Only the region corner is reachable with no edits.
            let slot = self.slot(0);
            let end = self.follow_snake(0, 0);
            self.furthest[slot] = Some(end);
            self.landing[slot] = Some(0);
        } else {
            let mut k = -(self.distance as isize);
            while k <= self.distance as isize {
                // A delete step comes from diagonal `k - 1`, an insert step from `k + 1`.
                // Candidates that leave the region grid are dropped so a valid path on
                // the other diagonal is not masked by an unreachable one.
                let mut entry = None;
                if let Some(x) = self.prev_reach(self.slot(k - 1))
                    && x < self.old_len()
                {
                    entry = Some(x + 1);
                }
                if let Some(x) = self.prev_reach(self.slot(k + 1))
                    && (x as isize) - k <= self.new_len() as isize
                {
                    entry = Some(entry.map_or(x, |best| best.max(x)));
                }

                let slot = self.slot(k);
                match entry {
                    None => {
                        self.furthest[slot] = None;
                        self.landing[slot] = None;
                    }
                    Some(x) => {
                        self.furthest[slot] = Some(self.follow_snake(x, x as isize - k));
                        self.landing[slot] = Some(x);
                    }
                }
                k += 2;
            }
        }
        self.distance += 1;
    }

    /// Line range covered by this frontier on original diagonal `k`.
    fn range(&self, k: isize, previous: bool) -> Option<(usize, usize)> {
        let search_k = if self.reverse { self.delta - k } else { k };
        let slot = self.slot(search_k);
        let furthest = if previous {
            &self.prev_furthest
        } else {
            &self.furthest
        };
        let landing = if previous {
            &self.prev_landing
        } else {
            &self.landing
        };
        let hi = furthest.get(slot).copied().flatten()?;
        let lo = landing.get(slot).copied().flatten()?;
        if self.reverse {
            Some((self.old_hi - hi, self.old_hi - lo))
        } else {
            Some((self.old_lo + lo, self.old_lo + hi))
        }
    }

    /// Furthest line reached on array slot `slot` by the previous frontier.
    fn prev_reach(&self, slot: usize) -> Option<usize> {
        self.prev_furthest.get(slot).copied()?
    }

    /// Index of diagonal `k` in the frontier arrays.
    fn slot(&self, k: isize) -> usize {
        (k + self.offset) as usize
    }

    /// Extends a path along equal lines from `(x, y)` and returns the line reached.
    fn follow_snake(&self, x: usize, y: isize) -> usize {
        let mut end = x;
        let mut ey = y;
        while end < self.old_len()
            && ey >= 0
            && (ey as usize) < self.new_len()
            && self.at_old(end) == self.at_new(ey as usize)
        {
            end += 1;
            ey += 1;
        }
        end
    }

    fn old_len(&self) -> usize {
        self.old_hi - self.old_lo
    }

    fn new_len(&self) -> usize {
        self.new_hi - self.new_lo
    }

    fn at_old(&self, x: usize) -> &str {
        if self.reverse {
            self.old[self.old_hi - 1 - x]
        } else {
            self.old[self.old_lo + x]
        }
    }

    fn at_new(&self, y: usize) -> &str {
        if self.reverse {
            self.new[self.new_hi - 1 - y]
        } else {
            self.new[self.new_lo + y]
        }
    }
}

fn make_hunk(
    old_start: usize,
    old_lines: &[&str],
    new_start: usize,
    new_lines: &[&str],
) -> DiffHunk {
    let kind = match (old_lines.is_empty(), new_lines.is_empty()) {
        (true, false) => DiffHunkKind::Added,
        (false, true) => DiffHunkKind::Deleted,
        _ => DiffHunkKind::Modified,
    };
    DiffHunk {
        kind,
        old_start,
        old_lines: old_lines.iter().map(|s| (*s).to_owned()).collect(),
        new_start,
        new_lines: new_lines.iter().map(|s| (*s).to_owned()).collect(),
    }
}

/// Returns the index of the next or previous hunk relative to `current_line`
/// (0-based), wrapping around at the ends of the file.
pub fn next_hunk_index(hunks: &[DiffHunk], current_line: usize, forward: bool) -> Option<usize> {
    if hunks.is_empty() {
        return None;
    }
    if forward {
        hunks
            .iter()
            .position(|h| h.new_start > current_line)
            .or(Some(0))
    } else {
        hunks
            .iter()
            .rposition(|h| h.new_start < current_line)
            .or(Some(hunks.len() - 1))
    }
}

/// Finds the hunk covering `line` (0-based). For [`DiffHunkKind::Deleted`] hunks,
/// matches the anchor line or the line immediately above it when at EOF.
pub fn hunk_at_line(hunks: &[DiffHunk], line: usize) -> Option<usize> {
    hunks.iter().position(|h| match h.kind {
        DiffHunkKind::Deleted => {
            line == h.new_start || (h.new_start > 0 && line == h.new_start - 1)
        }
        DiffHunkKind::Added | DiffHunkKind::Modified => line >= h.new_start && line < h.new_end(),
    })
}

/// Formats a hunk's lines for display in the inline diff peek panel.
///
/// Original `HEAD` lines carry `'-'`; current lines carry `'+'`.
pub fn format_hunk_peek_lines(hunk: &DiffHunk) -> Vec<(char, String)> {
    let mut out = Vec::with_capacity(hunk.old_lines.len() + hunk.new_lines.len());
    for line in &hunk.old_lines {
        out.push(('-', line.clone()));
    }
    for line in &hunk.new_lines {
        out.push(('+', line.clone()));
    }
    out
}

/// Computes an atomic [`TextEdit`] that reverts `hunk` in `current` back to its
/// `HEAD` baseline lines, preserving the document's line ending style (`LF` / `CRLF`).
pub fn compute_revert_hunk_edit(current: &str, hunk: &DiffHunk) -> Option<TextEdit> {
    let ending = LineEnding::detect(current);
    let eol = ending.as_str();
    let ends_with_newline = current.ends_with('\n');
    let lines = line_byte_ranges(current);

    let (start_byte, end_byte, needs_leading_eol) = match hunk.kind {
        DiffHunkKind::Deleted => {
            if lines.is_empty() {
                (0, 0, false)
            } else if hunk.new_start >= lines.len() {
                let last_end = current.len();
                (last_end, last_end, !ends_with_newline)
            } else {
                (lines[hunk.new_start].0, lines[hunk.new_start].0, false)
            }
        }
        DiffHunkKind::Added | DiffHunkKind::Modified => {
            if hunk.new_lines.is_empty() || hunk.new_start >= lines.len() {
                return None;
            }
            let first = hunk.new_start;
            let last = (hunk.new_start + hunk.new_lines.len() - 1).min(lines.len() - 1);
            let start = lines[first].0;
            let end = lines[last].1;
            // When reverting an `Added` hunk at the very end of a file with no trailing newline,
            // also remove the preceding newline so no stray blank line remains.
            if hunk.kind == DiffHunkKind::Added
                && last + 1 == lines.len()
                && !ends_with_newline
                && first > 0
            {
                let prev_line_end = lines[first - 1].1;
                let prev_content_end = current[..prev_line_end]
                    .trim_end_matches(['\r', '\n'])
                    .len();
                (prev_content_end, end, false)
            } else {
                (start, end, false)
            }
        }
    };

    let mut replacement = String::new();
    if !hunk.old_lines.is_empty() {
        if needs_leading_eol {
            replacement.push_str(eol);
        }
        for (idx, line) in hunk.old_lines.iter().enumerate() {
            if idx > 0 {
                replacement.push_str(eol);
            }
            replacement.push_str(line);
        }
        // Preserve trailing newline when replacing a slice that ended with one,
        // or when inserting before an existing line in the buffer.
        let replaced_ended_with_newline = if start_byte == end_byte {
            hunk.new_start < lines.len() || ends_with_newline
        } else {
            current[start_byte..end_byte].ends_with('\n')
        };
        if replaced_ended_with_newline {
            replacement.push_str(eol);
        }
    }

    let cursor = start_byte.min(current.len());
    Some(TextEdit {
        byte_range: start_byte..end_byte,
        new_selection: cursor..cursor,
        replacement,
    })
}

/// Returns `(start_byte, end_byte_including_eol)` for each logical line in `text`.
fn line_byte_ranges(text: &str) -> Vec<(usize, usize)> {
    if text.is_empty() {
        return Vec::new();
    }
    let mut ranges = Vec::new();
    let mut start = 0;
    for (idx, ch) in text.char_indices() {
        if ch == '\n' {
            ranges.push((start, idx + 1));
            start = idx + 1;
        }
    }
    if start < text.len() {
        ranges.push((start, text.len()));
    }
    ranges
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use super::*;

    fn apply_edit(text: &str, edit: &TextEdit) -> String {
        let mut out = String::with_capacity(text.len() + edit.replacement.len());
        out.push_str(&text[..edit.byte_range.start]);
        out.push_str(&edit.replacement);
        out.push_str(&text[edit.byte_range.end..]);
        out
    }

    /// Deterministic xorshift generator so property tests need no dependency.
    struct Rng(u64);

    impl Rng {
        fn next(&mut self) -> u64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            self.0
        }

        fn below(&mut self, bound: usize) -> usize {
            (self.next() % bound as u64) as usize
        }
    }

    fn join_lines(lines: &[String]) -> String {
        let mut text = lines.join("\n");
        if !lines.is_empty() {
            text.push('\n');
        }
        text
    }

    /// Replays hunks against the baseline to rebuild the current buffer.
    fn replay(baseline: &str, hunks: &[DiffHunk]) -> String {
        let old_lines = split_lines(baseline);
        let mut out: Vec<&str> = Vec::new();
        let mut cursor = 0;
        for hunk in hunks {
            out.extend_from_slice(&old_lines[cursor..hunk.old_start]);
            out.extend(hunk.new_lines.iter().map(String::as_str));
            cursor = hunk.old_start + hunk.old_lines.len();
        }
        out.extend_from_slice(&old_lines[cursor..]);
        out.join("\n") + if out.is_empty() { "" } else { "\n" }
    }

    /// Reference LCS length, used only to check the diff stays minimal.
    fn lcs_length(a: &[&str], b: &[&str]) -> usize {
        let mut prev = vec![0usize; b.len() + 1];
        for i in (0..a.len()).rev() {
            let mut curr = vec![0usize; b.len() + 1];
            for j in (0..b.len()).rev() {
                curr[j] = if a[i] == b[j] {
                    prev[j + 1] + 1
                } else {
                    prev[j].max(curr[j + 1])
                };
            }
            prev = curr;
        }
        prev[0]
    }

    #[test]
    fn random_diffs_replay_to_current_and_stay_minimal() {
        let mut rng = Rng(0x2545_F491_4F6C_DD1D);
        for case in 0..500 {
            // Alphabet size 1 forces heavy ties, which is where diff alignment is
            // easiest to get wrong.
            let alphabet = 1 + rng.below(5);
            let old: Vec<String> = (0..1 + rng.below(40))
                .map(|_| format!("l{}", rng.below(alphabet)))
                .collect();
            let new: Vec<String> = (0..1 + rng.below(40))
                .map(|_| format!("l{}", rng.below(alphabet)))
                .collect();
            let baseline = join_lines(&old);
            let current = join_lines(&new);

            let hunks = compute_diff_hunks(Some(&baseline), &current);
            assert_eq!(
                replay(&baseline, &hunks),
                current,
                "replay failed for case {case}: {old:?} vs {new:?}"
            );

            let edits: usize = hunks
                .iter()
                .map(|h| h.old_lines.len() + h.new_lines.len())
                .sum();
            let old_refs: Vec<&str> = old.iter().map(String::as_str).collect();
            let new_refs: Vec<&str> = new.iter().map(String::as_str).collect();
            let expected = old_refs.len() + new_refs.len() - 2 * lcs_length(&old_refs, &new_refs);
            assert_eq!(
                edits, expected,
                "diff for case {case} is not minimal: {old:?} vs {new:?}"
            );
        }
    }

    #[test]
    fn edits_at_both_ends_of_a_large_file_stay_separate_hunks() {
        const LINES: usize = 3000;
        let mut baseline = String::new();
        for i in 0..LINES {
            baseline.push_str(&format!("line {i}\n"));
        }
        let mut current = String::from("head edit\n");
        for i in 1..LINES - 1 {
            current.push_str(&format!("line {i}\n"));
        }
        current.push_str("tail edit\n");

        let hunks = compute_diff_hunks(Some(&baseline), &current);
        assert_eq!(hunks.len(), 2);

        assert_eq!(hunks[0].kind, DiffHunkKind::Modified);
        assert_eq!(hunks[0].old_start, 0);
        assert_eq!(hunks[0].old_lines, vec!["line 0"]);
        assert_eq!(hunks[0].new_start, 0);
        assert_eq!(hunks[0].new_lines, vec!["head edit"]);

        assert_eq!(hunks[1].kind, DiffHunkKind::Modified);
        assert_eq!(hunks[1].old_start, LINES - 1);
        assert_eq!(hunks[1].old_lines, vec!["line 2999"]);
        assert_eq!(hunks[1].new_start, LINES - 1);
        assert_eq!(hunks[1].new_lines, vec!["tail edit"]);
    }

    #[test]
    fn crlf_baseline_and_lf_baseline_produce_identical_hunks() {
        let lf_baseline = "alpha\nbeta\ngamma\ndelta\n";
        let crlf_baseline = "alpha\r\nbeta\r\ngamma\r\ndelta\r\n";
        let current = "alpha\r\nBETA\r\ngamma\nDELTA\nextra\n";

        let lf = compute_diff_hunks(Some(lf_baseline), current);
        let crlf = compute_diff_hunks(Some(crlf_baseline), current);
        assert_eq!(lf, crlf);
        assert_eq!(lf.len(), 2);
        assert_eq!(lf[0].old_lines, vec!["beta"]);
        assert_eq!(lf[0].new_lines, vec!["BETA"]);
        assert_eq!(lf[1].old_lines, vec!["delta"]);
        assert_eq!(lf[1].new_lines, vec!["DELTA", "extra"]);
    }

    #[test]
    fn large_file_with_scattered_edits_diffs_quickly() {
        const LINES: usize = 20_000;
        let mut baseline = String::new();
        let mut current = String::new();
        for i in 0..LINES {
            let line = format!("line {i}\n");
            baseline.push_str(&line);
            if i % 500 == 0 && i > 0 {
                current.push_str(&format!("edited {i}\n"));
            } else {
                current.push_str(&line);
            }
        }

        let start = Instant::now();
        let hunks = compute_diff_hunks(Some(&baseline), &current);
        let elapsed = start.elapsed();

        assert_eq!(hunks.len(), 39);
        assert!(elapsed < Duration::from_secs(2), "diff took {elapsed:?}");
    }

    #[test]
    fn identical_lf_and_crlf_produce_no_hunks() {
        let base = "alpha\nbeta\ngamma\n";
        let cur = "alpha\r\nbeta\r\ngamma\r\n";
        assert!(compute_diff_hunks(Some(base), cur).is_empty());
    }

    #[test]
    fn untracked_file_is_single_added_hunk() {
        let cur = "line 1\nline 2\n";
        let hunks = compute_diff_hunks(None, cur);
        assert_eq!(hunks.len(), 1);
        assert_eq!(hunks[0].kind, DiffHunkKind::Added);
        assert_eq!(hunks[0].new_start, 0);
        assert_eq!(hunks[0].new_lines, vec!["line 1", "line 2"]);
        assert!(hunks[0].old_lines.is_empty());
    }

    #[test]
    fn detects_added_modified_and_deleted_hunks() {
        let base = "a\nb\nc\nd\ne\nf\n";
        let cur = "a\nB\nc\ne\ne2\nf\n";
        let hunks = compute_diff_hunks(Some(base), cur);
        assert_eq!(hunks.len(), 3);

        assert_eq!(hunks[0].kind, DiffHunkKind::Modified);
        assert_eq!(hunks[0].new_start, 1);
        assert_eq!(hunks[0].old_lines, vec!["b"]);
        assert_eq!(hunks[0].new_lines, vec!["B"]);

        assert_eq!(hunks[1].kind, DiffHunkKind::Deleted);
        assert_eq!(hunks[1].new_start, 3);
        assert_eq!(hunks[1].old_lines, vec!["d"]);
        assert!(hunks[1].new_lines.is_empty());

        assert_eq!(hunks[2].kind, DiffHunkKind::Added);
        assert_eq!(hunks[2].new_start, 4);
        assert!(hunks[2].old_lines.is_empty());
        assert_eq!(hunks[2].new_lines, vec!["e2"]);
    }

    #[test]
    fn next_hunk_navigation_wraps_forward_and_backward() {
        let base = "a\nb\nc\nd\ne\n";
        let cur = "A\nb\nc\nD\ne\n";
        let hunks = compute_diff_hunks(Some(base), cur);
        assert_eq!(hunks.len(), 2);

        assert_eq!(next_hunk_index(&hunks, 0, true), Some(1));
        assert_eq!(next_hunk_index(&hunks, 3, true), Some(0));
        assert_eq!(next_hunk_index(&hunks, 3, false), Some(0));
        assert_eq!(next_hunk_index(&hunks, 0, false), Some(1));
    }

    #[test]
    fn hunk_at_line_matches_added_modified_and_deleted() {
        let base = "a\nb\nc\nd\n";
        let cur = "a\nB\nd\n";
        let hunks = compute_diff_hunks(Some(base), cur);
        assert_eq!(hunk_at_line(&hunks, 0), None);
        assert_eq!(hunk_at_line(&hunks, 1), Some(0));
        assert_eq!(hunk_at_line(&hunks, 2), None);

        let del_base = "a\nb\nc\n";
        let del_cur = "a\nc\n";
        let del_hunks = compute_diff_hunks(Some(del_base), del_cur);
        assert_eq!(hunk_at_line(&del_hunks, 1), Some(0));
    }

    #[test]
    fn revert_modified_hunk_preserves_crlf() {
        let base = "one\ntwo\nthree\n";
        let cur = "one\r\nTWO\r\nthree\r\n";
        let hunks = compute_diff_hunks(Some(base), cur);
        assert_eq!(hunks.len(), 1);
        let edit = compute_revert_hunk_edit(cur, &hunks[0]).expect("revert edit");
        assert_eq!(apply_edit(cur, &edit), "one\r\ntwo\r\nthree\r\n");
    }

    #[test]
    fn revert_added_hunk_removes_only_that_hunk() {
        let base = "a\nb\nc\n";
        let cur = "a\nextra\nb\nC\n";
        let hunks = compute_diff_hunks(Some(base), cur);
        assert_eq!(hunks.len(), 2);
        let edit = compute_revert_hunk_edit(cur, &hunks[0]).expect("revert edit");
        assert_eq!(apply_edit(cur, &edit), "a\nb\nC\n");
    }

    #[test]
    fn revert_deleted_hunk_restores_deleted_lines() {
        let base = "a\nb\nc\n";
        let cur = "a\nc\n";
        let hunks = compute_diff_hunks(Some(base), cur);
        assert_eq!(hunks.len(), 1);
        assert_eq!(hunks[0].kind, DiffHunkKind::Deleted);
        let edit = compute_revert_hunk_edit(cur, &hunks[0]).expect("revert edit");
        assert_eq!(apply_edit(cur, &edit), "a\nb\nc\n");
    }

    #[test]
    fn revert_deleted_hunk_at_eof_without_trailing_newline() {
        let base = "a\nb";
        let cur = "a";
        let hunks = compute_diff_hunks(Some(base), cur);
        assert_eq!(hunks.len(), 1);
        let edit = compute_revert_hunk_edit(cur, &hunks[0]).expect("revert edit");
        assert_eq!(apply_edit(cur, &edit), "a\nb");
    }

    #[test]
    fn format_hunk_peek_lines_prefixes_old_and_new() {
        let base = "old\n";
        let cur = "new\n";
        let hunks = compute_diff_hunks(Some(base), cur);
        assert_eq!(
            format_hunk_peek_lines(&hunks[0]),
            vec![('-', "old".to_string()), ('+', "new".to_string())]
        );
    }
}
