use super::parser_summary::{BlockState, PrefixSummary};
use super::{LineSource, SourceLine};
use crate::markdown::structure::{LineStructure, classify};
use std::{cmp::Ordering, ops::Range};
use sum_tree::{Bias, ContextLessSummary, Item, SeekTarget, SumTree};

#[derive(Clone, Copy, Debug)]
struct StructureLine {
    count: usize,
    raw: LineStructure,
    projected: LineStructure,
    is_boundary: bool,
}

impl StructureLine {
    fn new(line: &str) -> Self {
        let raw = classify(line);
        let projected = if raw.quote_prefix == 0 {
            raw
        } else {
            classify(&line[raw.quote_prefix..])
        };
        let is_boundary = raw.is_fence || projected.is_fence || projected.is_math_delim;
        Self {
            count: 1,
            raw,
            projected,
            is_boundary,
        }
    }

    #[inline]
    fn effective_quote_depth(&self, state: BlockState, in_quote: bool) -> usize {
        if state.is_raw_code() || self.raw.is_fence {
            0
        } else if self.raw.bare_quote_prefix > 0 && in_quote {
            self.raw.bare_quote_depth
        } else {
            self.raw.quote_depth
        }
    }

    #[inline]
    fn is_effective_blank(&self, state: BlockState, in_quote: bool) -> bool {
        if state.is_raw_code() {
            self.raw.is_blank
        } else if self.raw.bare_quote_prefix > 0 && !self.raw.is_fence {
            in_quote
        } else {
            self.projected.is_blank
        }
    }

    fn runs(lines: impl Iterator<Item = Self>) -> impl Iterator<Item = Self> {
        let mut lines = lines.peekable();
        std::iter::from_fn(move || {
            let mut run = lines.next()?;
            while !run.is_boundary
                && !run.projected.is_heading
                && !(run.raw.quote_prefix > 0 && run.raw.bare_quote_prefix > 0)
                && lines.peek().is_some_and(|next| {
                    !next.is_boundary
                        && !next.projected.is_heading
                        && !(next.raw.quote_prefix > 0 && next.raw.bare_quote_prefix > 0)
                        && next.raw.is_blank == run.raw.is_blank
                        && next.projected.is_blank == run.projected.is_blank
                        && next.raw.quote_prefix == run.raw.quote_prefix
                        && next.raw.quote_depth == run.raw.quote_depth
                        && next.raw.bare_quote_prefix == run.raw.bare_quote_prefix
                        && next.raw.bare_quote_depth == run.raw.bare_quote_depth
                })
            {
                run.count += lines.next().unwrap().count;
            }
            Some(run)
        })
    }
}

/// Finite-state transfer function `(BlockState, in_quote) -> out_quote`
/// packed into 8 bits (`bit = state * 2 + usize::from(in_quote)`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct QuoteFlow(u8);

impl QuoteFlow {
    const IDENTITY: Self = Self(0b1010_1010);

    #[inline]
    const fn out(self, state: usize, in_quote: bool) -> bool {
        (self.0 & (1 << (state * 2 + in_quote as usize))) != 0
    }

    #[inline]
    fn line(raw: LineStructure) -> Self {
        let mut bits = 0u8;
        for state in 0..BlockState::COUNT {
            let is_raw = BlockState::from_usize(state).is_raw_code();
            for q in 0..2 {
                let out_quote = if is_raw || raw.is_fence {
                    false
                } else if raw.quote_prefix > 0 {
                    true
                } else if raw.bare_quote_prefix > 0 {
                    q != 0
                } else {
                    false
                };
                if out_quote {
                    bits |= 1 << (state * 2 + q);
                }
            }
        }
        Self(bits)
    }

    #[inline]
    fn compose(self, parser: &PrefixSummary, other: Self) -> Self {
        let mut bits = 0u8;
        for state in 0..BlockState::COUNT {
            let mid_state = parser.0[state].exit as usize;
            for q in 0..2 {
                let mid_q = self.out(state, q != 0);
                if other.out(mid_state, mid_q) {
                    bits |= 1 << (state * 2 + q);
                }
            }
        }
        Self(bits)
    }
}

impl Default for QuoteFlow {
    fn default() -> Self {
        Self::IDENTITY
    }
}

#[derive(Clone, Copy, Debug, Default)]
struct StructureSummary {
    lines: usize,
    parser: PrefixSummary,
    quote_flow: QuoteFlow,
    last_non_blank: [[usize; 2]; BlockState::COUNT],
    outline_markers: usize,
    long_fences: usize,
    fence_closes: usize,
}

impl Item for StructureLine {
    type Summary = StructureSummary;

    fn summary(&self, (): ()) -> StructureSummary {
        let is_outline_marker = self.is_boundary || self.projected.is_heading;
        let parser = if is_outline_marker {
            PrefixSummary::line(self.raw, self.projected)
        } else {
            PrefixSummary::neutral()
        };
        let quote_flow = QuoteFlow::line(self.raw);
        let mut last_non_blank = [[0usize; 2]; BlockState::COUNT];
        for (state, slots) in last_non_blank.iter_mut().enumerate() {
            let is_raw = BlockState::from_usize(state).is_raw_code();
            for (q, slot) in slots.iter_mut().enumerate() {
                let is_blank = if is_raw {
                    self.raw.is_blank
                } else if self.raw.bare_quote_prefix > 0 && !self.raw.is_fence {
                    q != 0
                } else {
                    self.projected.is_blank
                };
                *slot = usize::from(!is_blank) * self.count;
            }
        }
        let long_fences =
            usize::from(self.raw.fence_ticks > 3 || self.projected.fence_ticks > 3) * self.count;
        let fence_closes =
            usize::from(self.raw.is_fence_close || self.projected.is_fence_close) * self.count;
        StructureSummary {
            lines: self.count,
            parser,
            quote_flow,
            last_non_blank,
            outline_markers: usize::from(is_outline_marker),
            long_fences,
            fence_closes,
        }
    }
}

impl ContextLessSummary for StructureSummary {
    fn zero() -> Self {
        Self::default()
    }

    fn add_summary(&mut self, other: &Self) {
        for state in 0..BlockState::COUNT {
            let mid_state = self.parser.0[state].exit as usize;
            for q in 0..2 {
                let mid_q = usize::from(self.quote_flow.out(state, q != 0));
                let other_last = other.last_non_blank[mid_state][mid_q];
                if other_last > 0 {
                    self.last_non_blank[state][q] = self.lines + other_last;
                }
            }
        }
        self.quote_flow = self.quote_flow.compose(&self.parser, other.quote_flow);
        self.lines += other.lines;
        self.parser.append(&other.parser);
        self.outline_markers += other.outline_markers;
        self.long_fences += other.long_fences;
        self.fence_closes += other.fence_closes;
    }
}

struct Lines(usize);

impl<'a> SeekTarget<'a, StructureSummary, StructureSummary> for Lines {
    fn cmp(&self, location: &StructureSummary, (): ()) -> Ordering {
        Ord::cmp(&self.0, &location.lines)
    }
}

struct NonBlank(usize);

impl<'a> SeekTarget<'a, StructureSummary, StructureSummary> for NonBlank {
    fn cmp(&self, location: &StructureSummary, (): ()) -> Ordering {
        Ord::cmp(&self.0, &location.last_non_blank[0][0])
    }
}

#[derive(Clone, Copy)]
enum PrefixCounter {
    CodeOpen,
    CodeClose,
    MathOpen,
    MathClose,
    Heading,
}

struct PrefixSeek {
    kind: PrefixCounter,
    target: usize,
}

impl<'a> SeekTarget<'a, StructureSummary, StructureSummary> for PrefixSeek {
    fn cmp(&self, location: &StructureSummary, (): ()) -> Ordering {
        let transition = location.parser.0[BlockState::Outside as usize];
        let count = match self.kind {
            PrefixCounter::CodeOpen => transition.code_opens,
            PrefixCounter::CodeClose => transition.code_closes,
            PrefixCounter::MathOpen => transition.math_opens,
            PrefixCounter::MathClose => transition.math_closes,
            PrefixCounter::Heading => transition.headings,
        };
        Ord::cmp(&self.target, &count)
    }
}

struct LongFenceSeek(usize);

impl<'a> SeekTarget<'a, StructureSummary, StructureSummary> for LongFenceSeek {
    fn cmp(&self, location: &StructureSummary, (): ()) -> Ordering {
        Ord::cmp(&self.0, &location.long_fences)
    }
}

struct FenceCloseSeek(usize);

impl<'a> SeekTarget<'a, StructureSummary, StructureSummary> for FenceCloseSeek {
    fn cmp(&self, location: &StructureSummary, (): ()) -> Ordering {
        Ord::cmp(&self.0, &location.fence_closes)
    }
}

/// Paired O(log N) index of fenced code blocks, math blocks, quote prefixes,
/// and blank separator runs. Unclosed opening delimiters are neutralized so
/// only closed blocks take effect.
#[derive(Clone, Debug)]
pub(crate) struct StructureIndex {
    tree: SumTree<StructureLine>,
    effective_tree: Option<SumTree<StructureLine>>,
    suppressed_line: Option<usize>,
    #[cfg(test)]
    pub(super) classified_lines: usize,
}

fn seek_counter_in(
    tree: &SumTree<StructureLine>,
    kind: PrefixCounter,
    ordinal: usize,
) -> SourceLine {
    let mut cursor = tree.cursor::<StructureSummary>(());
    cursor.seek(
        &PrefixSeek {
            kind,
            target: ordinal,
        },
        Bias::Right,
    );
    SourceLine::new(cursor.start().lines)
}

fn neutralize_line(tree: &SumTree<StructureLine>, line_idx: usize) -> SumTree<StructureLine> {
    let mut cursor = tree.cursor::<StructureSummary>(());
    let mut next = cursor.slice(&Lines(line_idx), Bias::Right);
    if let Some(item) = cursor.item() {
        let prefix_count = line_idx - cursor.start().lines;
        if prefix_count > 0 {
            next.push(
                StructureLine {
                    count: prefix_count,
                    ..*item
                },
                (),
            );
        }
        next.push(
            StructureLine {
                count: 1,
                raw: LineStructure {
                    is_fence: false,
                    is_fence_close: false,
                    fence_ticks: 0,
                    is_math_delim: false,
                    ..item.raw
                },
                projected: LineStructure {
                    is_fence: false,
                    is_fence_close: false,
                    fence_ticks: 0,
                    is_math_delim: false,
                    ..item.projected
                },
                is_boundary: false,
            },
            (),
        );
    }
    cursor.seek_forward(&Lines(line_idx + 1), Bias::Right);
    let tail = cursor.item().and_then(|item| {
        let skipped = (line_idx + 1) - cursor.start().lines;
        (skipped > 0).then(|| StructureLine {
            count: item.count - skipped,
            ..*item
        })
    });
    if tail.is_some() {
        cursor.next();
    }
    next.extend(tail, ());
    next.append(cursor.suffix(), ());
    next
}

fn resolve_tree(
    tree: &SumTree<StructureLine>,
    suppressed_line: Option<usize>,
    allow_unclosed: bool,
) -> Option<SumTree<StructureLine>> {
    let suppressed = suppressed_line.filter(|&idx| idx < tree.summary().lines);
    if suppressed.is_none()
        && tree.summary().long_fences == 0
        && (allow_unclosed
            || tree.summary().parser.0[BlockState::Outside as usize].exit == BlockState::Outside)
    {
        return None;
    }
    let mut current = match suppressed {
        Some(idx) => neutralize_line(tree, idx),
        None => tree.clone(),
    };

    loop {
        let mut scan_from = 0usize;
        while current.summary().long_fences > 0 {
            let mut lf_cursor = current.cursor::<StructureSummary>(());
            lf_cursor.seek(&Lines(scan_from), Bias::Right);
            let base_long = lf_cursor.start().long_fences;
            if base_long >= current.summary().long_fences {
                break;
            }
            lf_cursor.seek_forward(&LongFenceSeek(base_long), Bias::Right);
            let Some(item) = lf_cursor.item() else {
                break;
            };
            let open_idx = lf_cursor.start().lines;
            let entering_state = lf_cursor.start().parser.0[BlockState::Outside as usize].exit;
            drop(lf_cursor);

            let open_spec = if entering_state == BlockState::Outside {
                if item.raw.fence_ticks > 3 {
                    Some((true, item.raw.fence_ticks))
                } else if !item.raw.is_fence && item.projected.fence_ticks > 3 {
                    Some((false, item.projected.fence_ticks))
                } else {
                    None
                }
            } else {
                None
            };

            let Some((is_raw, open_ticks)) = open_spec else {
                scan_from = open_idx + 1;
                continue;
            };

            let mut close_cursor = current.cursor::<StructureSummary>(());
            close_cursor.seek(&Lines(open_idx + 1), Bias::Right);
            let mut target_close = close_cursor.start().fence_closes;
            let total_closes = current.summary().fence_closes;
            let mut matched_close = None;
            let mut shorter_closes = Vec::new();
            while target_close < total_closes {
                close_cursor.seek_forward(&FenceCloseSeek(target_close), Bias::Right);
                let Some(c_item) = close_cursor.item() else {
                    break;
                };
                let c_idx = close_cursor.start().lines;
                let close_struct = if is_raw { c_item.raw } else { c_item.projected };
                if close_struct.is_fence_close {
                    if close_struct.fence_ticks >= open_ticks {
                        matched_close = Some(c_idx);
                        break;
                    }
                    shorter_closes.push(c_idx);
                }
                target_close += 1;
            }
            drop(close_cursor);

            if let Some(close_idx) = matched_close {
                for bad_idx in shorter_closes {
                    current = neutralize_line(&current, bad_idx);
                }
                scan_from = close_idx + 1;
            } else if allow_unclosed {
                for bad_idx in shorter_closes {
                    current = neutralize_line(&current, bad_idx);
                }
                break;
            } else {
                current = neutralize_line(&current, open_idx);
                scan_from = open_idx + 1;
            }
        }

        if allow_unclosed {
            break;
        }

        let total = current.summary().parser.0[BlockState::Outside as usize];
        let (kind, ordinal) = match total.exit {
            BlockState::Outside => break,
            BlockState::RawCode | BlockState::QuotedCode => {
                (PrefixCounter::CodeOpen, total.code_opens - 1)
            }
            BlockState::Math => (PrefixCounter::MathOpen, total.math_opens - 1),
        };
        let open_line = seek_counter_in(&current, kind, ordinal);
        current = neutralize_line(&current, open_line.index());
    }
    Some(current)
}

impl StructureIndex {
    pub(crate) fn new(source: &(impl LineSource + ?Sized)) -> Self {
        Self::new_with_suppressed(source, None)
    }

    pub(crate) fn new_with_suppressed(
        source: &(impl LineSource + ?Sized),
        suppressed_line: Option<usize>,
    ) -> Self {
        let tree = SumTree::from_iter(
            StructureLine::runs(source.source_lines().map(|line| StructureLine::new(&line))),
            (),
        );
        let suppressed_line = suppressed_line.filter(|&idx| idx < tree.summary().lines);
        let effective_tree = resolve_tree(&tree, suppressed_line, false);
        Self {
            tree,
            effective_tree,
            suppressed_line,
            #[cfg(test)]
            classified_lines: source.line_count(),
        }
    }

    pub(crate) fn set_suppressed_line(&mut self, suppressed_line: Option<usize>) -> bool {
        let clamped = suppressed_line.filter(|&idx| idx < self.len());
        if self.suppressed_line == clamped {
            return false;
        }
        self.suppressed_line = clamped;
        self.effective_tree = resolve_tree(&self.tree, self.suppressed_line, false);
        true
    }

    pub(crate) fn len(&self) -> usize {
        self.tree.summary().lines
    }

    pub(crate) fn optimistic(&self) -> Self {
        let effective_tree = resolve_tree(&self.tree, None, true);
        Self {
            tree: self.tree.clone(),
            effective_tree,
            suppressed_line: None,
            #[cfg(test)]
            classified_lines: self.classified_lines,
        }
    }

    pub(crate) fn has_unclosed_blocks(&self) -> bool {
        if self.tree.summary().long_fences == 0 {
            return self.tree.summary().parser.0[BlockState::Outside as usize].exit
                != BlockState::Outside;
        }
        resolve_tree(&self.tree, None, true).is_some_and(|resolved| {
            resolved.summary().parser.0[BlockState::Outside as usize].exit != BlockState::Outside
        })
    }

    fn active_tree(&self) -> &SumTree<StructureLine> {
        self.effective_tree.as_ref().unwrap_or(&self.tree)
    }

    pub(crate) fn heading_count(&self) -> usize {
        self.active_tree().summary().parser.0[BlockState::Outside as usize].headings
    }

    pub(crate) fn heading_entry_at_or_before(
        &self,
        line: SourceLine,
    ) -> Option<(usize, SourceLine)> {
        if self.len() == 0 {
            return None;
        }
        let target = line.index().min(self.len() - 1);
        let mut cursor = self.active_tree().cursor::<StructureSummary>(());
        cursor.seek(&Lines(target), Bias::Right);
        let count_through_line = cursor.end().parser.0[BlockState::Outside as usize].headings;
        if count_through_line == 0 {
            return None;
        }
        let ordinal = count_through_line - 1;
        Some((ordinal, self.seek_counter(PrefixCounter::Heading, ordinal)))
    }

    #[cfg(test)]
    pub(crate) fn heading_at_or_before(&self, line: SourceLine) -> Option<SourceLine> {
        self.heading_entry_at_or_before(line).map(|(_, line)| line)
    }

    pub(crate) fn heading_entries_in_range(&self, range: Range<usize>) -> Vec<(SourceLine, usize)> {
        let total = self.heading_count();
        let start = range.start.min(total);
        let end = range.end.min(total);
        if start >= end {
            return Vec::new();
        }
        let mut entries = Vec::with_capacity(end - start);
        let mut cursor = self.active_tree().cursor::<StructureSummary>(());
        for ordinal in start..end {
            cursor.seek_forward(
                &PrefixSeek {
                    kind: PrefixCounter::Heading,
                    target: ordinal,
                },
                Bias::Right,
            );
            let quote_prefix = cursor.item().map_or(0, |item| item.raw.quote_prefix);
            entries.push((SourceLine::new(cursor.start().lines), quote_prefix));
        }
        entries
    }

    /// Splices `old` with `new` and returns whether headings or their line numbers may have changed.
    pub(crate) fn splice(
        &mut self,
        old: Range<usize>,
        source: &(impl LineSource + ?Sized),
        new: Range<usize>,
    ) -> bool {
        let mut cursor = self.tree.cursor::<StructureSummary>(());
        let mut tree = cursor.slice(&Lines(old.start), Bias::Right);
        let markers_before_old_start = cursor.start().outline_markers;
        if let Some(item) = cursor.item() {
            let count = old.start - cursor.start().lines;
            if count > 0 {
                tree.push(StructureLine { count, ..*item }, ());
            }
        }
        cursor.seek_forward(&Lines(old.end), Bias::Right);
        let removed_markers = cursor.start().outline_markers - markers_before_old_start;
        let tail = cursor.item().and_then(|item| {
            let skipped = old.end - cursor.start().lines;
            (skipped > 0).then(|| StructureLine {
                count: item.count - skipped,
                ..*item
            })
        });
        if tail.is_some() {
            cursor.next();
        }
        let mut new_has_marker = false;
        tree.extend(
            StructureLine::runs(new.clone().map(|line| {
                let structure_line = StructureLine::new(&source.source_line(SourceLine::new(line)));
                new_has_marker |= structure_line.is_boundary || structure_line.projected.is_heading;
                structure_line
            })),
            (),
        );
        tree.extend(tail, ());
        tree.append(cursor.suffix(), ());
        drop(cursor);
        self.tree = tree;
        if let Some(s) = self.suppressed_line {
            if s >= old.end {
                self.suppressed_line = Some(s - old.len() + new.len());
            } else if s >= old.start {
                self.suppressed_line = None;
            }
        }
        self.suppressed_line = self.suppressed_line.filter(|&idx| idx < self.len());
        self.effective_tree = resolve_tree(&self.tree, self.suppressed_line, false);
        #[cfg(test)]
        {
            self.classified_lines += new.len();
        }
        removed_markers > 0
            || new_has_marker
            || (old.len() != new.len() && self.heading_count() > 0)
    }

    fn seek_counter(&self, kind: PrefixCounter, ordinal: usize) -> SourceLine {
        seek_counter_in(self.active_tree(), kind, ordinal)
    }

    pub(crate) fn fence_range(&self, line: SourceLine) -> Option<(SourceLine, Option<SourceLine>)> {
        if line.index() >= self.len() {
            return None;
        }
        let tree = self.active_tree();
        let mut cursor = tree.cursor::<StructureSummary>(());
        cursor.seek(&Lines(line.index()), Bias::Right);
        let before = cursor.start().parser.0[BlockState::Outside as usize];
        let after = cursor.end().parser.0[BlockState::Outside as usize];
        let total = tree.summary().parser.0[BlockState::Outside as usize];
        if after.code_opens > before.code_opens {
            let ordinal = before.code_opens;
            let close = (total.code_closes > ordinal)
                .then(|| self.seek_counter(PrefixCounter::CodeClose, ordinal));
            Some((line, close))
        } else if before.exit.is_code() {
            let ordinal = before.code_opens - 1;
            let open = self.seek_counter(PrefixCounter::CodeOpen, ordinal);
            let close = if after.code_closes > before.code_closes {
                Some(line)
            } else if total.code_closes > ordinal {
                Some(self.seek_counter(PrefixCounter::CodeClose, ordinal))
            } else {
                None
            };
            Some((open, close))
        } else {
            None
        }
    }

    pub(crate) fn math_range(&self, line: SourceLine) -> Option<(SourceLine, Option<SourceLine>)> {
        if line.index() >= self.len() {
            return None;
        }
        let tree = self.active_tree();
        let mut cursor = tree.cursor::<StructureSummary>(());
        cursor.seek(&Lines(line.index()), Bias::Right);
        let before = cursor.start().parser.0[BlockState::Outside as usize];
        let after = cursor.end().parser.0[BlockState::Outside as usize];
        let total = tree.summary().parser.0[BlockState::Outside as usize];
        if after.math_opens > before.math_opens {
            let ordinal = before.math_opens;
            let close = (total.math_closes > ordinal)
                .then(|| self.seek_counter(PrefixCounter::MathClose, ordinal));
            Some((line, close))
        } else if before.exit.is_math() {
            let ordinal = before.math_opens - 1;
            let open = self.seek_counter(PrefixCounter::MathOpen, ordinal);
            let close = if after.math_closes > before.math_closes {
                Some(line)
            } else if total.math_closes > ordinal {
                Some(self.seek_counter(PrefixCounter::MathClose, ordinal))
            } else {
                None
            };
            Some((open, close))
        } else {
            None
        }
    }

    /// Returns `(is_in_code_fence_or_opener, is_closing_code_fence)`.
    pub(crate) fn fence_state(&self, line: SourceLine) -> (bool, bool) {
        match self.fence_range(line) {
            Some((_, Some(close))) if close == line => (false, true),
            Some(_) => (true, false),
            None => (false, false),
        }
    }

    pub(crate) fn quote_prefix(&self, line: SourceLine) -> usize {
        if line.index() >= self.len() {
            return 0;
        }
        let mut cursor = self.active_tree().cursor::<StructureSummary>(());
        cursor.seek(&Lines(line.index()), Bias::Right);
        cursor.item().map_or(0, |item| {
            let before = cursor.start();
            if before.parser.0[BlockState::Outside as usize]
                .exit
                .is_raw_code()
                || item.raw.is_fence
            {
                0
            } else if item.raw.bare_quote_prefix > 0
                && before.quote_flow.out(BlockState::Outside as usize, false)
            {
                item.raw.bare_quote_prefix
            } else {
                item.raw.quote_prefix
            }
        })
    }

    pub(crate) fn quote_depth(&self, line: SourceLine) -> usize {
        if line.index() >= self.len() {
            return 0;
        }
        let mut cursor = self.active_tree().cursor::<StructureSummary>(());
        cursor.seek(&Lines(line.index()), Bias::Right);
        cursor.item().map_or(0, |item| {
            let before = cursor.start();
            let state = before.parser.0[BlockState::Outside as usize].exit;
            let in_quote = before.quote_flow.out(BlockState::Outside as usize, false);
            item.effective_quote_depth(state, in_quote)
        })
    }

    pub(crate) fn is_in_code_block_after(&self, line: SourceLine) -> bool {
        if line.index() >= self.len() {
            return false;
        }
        let mut cursor = self.active_tree().cursor::<StructureSummary>(());
        cursor.seek(&Lines(line.index()), Bias::Right);
        cursor.end().parser.0[BlockState::Outside as usize]
            .exit
            .is_code()
    }

    pub(crate) fn blank_range(&self, row: usize) -> Option<Range<usize>> {
        if row >= self.len() {
            return None;
        }
        let mut cursor = self.active_tree().cursor::<StructureSummary>(());
        cursor.seek(&Lines(row), Bias::Right);
        let start = cursor.end().last_non_blank[BlockState::Outside as usize][0];
        if start > row {
            return None;
        }
        cursor.seek_forward(&NonBlank(row + 1), Bias::Right);
        Some(start..cursor.start().lines)
    }

    /// If `row` is blank within its quote container, returns
    /// `(same_depth_blank_range, preceded_by_container_content)`.
    ///
    /// Blank runs are isolated per quote container depth so a blank line inside
    /// a blockquote never merges with an adjacent top-level blank separator or
    /// different nesting level.
    pub(crate) fn container_blank_range(&self, row: usize) -> Option<(Range<usize>, bool)> {
        if row >= self.len() {
            return None;
        }
        let tree = self.active_tree();
        let mut cursor = tree.cursor::<StructureSummary>(());
        cursor.seek(&Lines(row), Bias::Right);
        let item = cursor.item()?;
        let before = cursor.start();
        let state = before.parser.0[BlockState::Outside as usize].exit;
        let in_quote = before.quote_flow.out(BlockState::Outside as usize, false);
        if !item.is_effective_blank(state, in_quote) {
            return None;
        }
        let depth = item.effective_quote_depth(state, in_quote);
        let mut start = before.lines;
        let mut end = before.lines + item.count;

        while start > 0 {
            let mut prev = tree.cursor::<StructureSummary>(());
            prev.seek(&Lines(start - 1), Bias::Right);
            let Some(prev_item) = prev.item() else {
                break;
            };
            let prev_before = prev.start();
            let prev_state = prev_before.parser.0[BlockState::Outside as usize].exit;
            let prev_in_quote = prev_before
                .quote_flow
                .out(BlockState::Outside as usize, false);
            if prev_item.is_effective_blank(prev_state, prev_in_quote)
                && prev_item.effective_quote_depth(prev_state, prev_in_quote) == depth
            {
                start = prev_before.lines;
            } else {
                break;
            }
        }

        while end < self.len() {
            cursor.next();
            let Some(next_item) = cursor.item() else {
                break;
            };
            let next_before = cursor.start();
            let next_state = next_before.parser.0[BlockState::Outside as usize].exit;
            let next_in_quote = next_before
                .quote_flow
                .out(BlockState::Outside as usize, false);
            if next_item.is_effective_blank(next_state, next_in_quote)
                && next_item.effective_quote_depth(next_state, next_in_quote) == depth
            {
                end = next_before.lines + next_item.count;
            } else {
                break;
            }
        }

        let preceded_by_content =
            start > 0 && self.quote_depth(SourceLine::new(start - 1)) >= depth;
        Some((start..end, preceded_by_content))
    }
}

#[cfg(test)]
pub(in crate::buffer) mod tests {
    use super::*;
    use crate::buffer::{LineSource, SourceLine, TextBuffer};

    #[test]
    fn neutral_source_runs_share_one_structure_item_and_survive_splices() {
        let mut rows = vec!["paragraph".to_string(); 200_000];
        let mut index = StructureIndex::new(&rows);
        assert_eq!(index.tree.iter().count(), 1);
        assert_eq!(index.len(), rows.len());
        rows.splice(
            100_000..100_001,
            ["```".into(), "code".into(), "```".into()],
        );
        index.splice(100_000..100_001, &rows, 100_000..100_003);
        let expected = StructureIndex::new(&rows);
        for row in [
            0,
            99_999,
            100_000,
            100_001,
            100_002,
            100_003,
            rows.len() - 1,
        ] {
            let line = SourceLine::new(row);
            assert_eq!(index.fence_range(line), expected.fence_range(line));
            assert_eq!(index.math_range(line), expected.math_range(line));
            assert_eq!(index.blank_range(row), expected.blank_range(row));
        }
        rows.splice(100_000..100_003, vec![String::new(); 3]);
        index.splice(100_000..100_003, &rows, 100_000..100_003);
        assert_eq!(index.blank_range(100_001), Some(100_000..100_003));
    }

    #[test]
    fn navigation_summaries_keep_blank_metadata_compact() {
        assert!(std::mem::size_of::<StructureSummary>() <= 512);
    }

    /// Forward prefix-scan reference for paired blocks, independent of SumTree.
    struct VecIndex<'a> {
        lines: &'a [String],
        fences: Vec<Option<(SourceLine, Option<SourceLine>)>>,
        maths: Vec<Option<(SourceLine, Option<SourceLine>)>>,
        quote_prefixes: Vec<usize>,
        headings: Vec<SourceLine>,
    }

    impl<'a> VecIndex<'a> {
        fn build(lines: &'a [String]) -> Self {
            let mut suppressed = vec![false; lines.len()];
            let mut fences = vec![None; lines.len()];
            let mut maths = vec![None; lines.len()];
            let mut quote_prefixes = vec![0; lines.len()];
            let mut headings = Vec::new();

            loop {
                fences.fill(None);
                maths.fill(None);
                quote_prefixes.fill(0);
                headings.clear();
                let mut state = BlockState::Outside;
                let mut active_open: Option<usize> = None;
                let mut active_open_ticks = 0u16;
                let mut in_quote = false;

                for (i, text) in lines.iter().enumerate() {
                    let mut raw = classify(text);
                    let mut projected = classify(&text[raw.quote_prefix..]);
                    if suppressed[i] {
                        raw.is_fence = false;
                        raw.is_fence_close = false;
                        raw.fence_ticks = 0;
                        raw.is_math_delim = false;
                        projected.is_fence = false;
                        projected.is_fence_close = false;
                        projected.fence_ticks = 0;
                        projected.is_math_delim = false;
                    }
                    let qp = if state.is_raw_code() || raw.is_fence {
                        0
                    } else if raw.bare_quote_prefix > 0 && in_quote {
                        raw.bare_quote_prefix
                    } else {
                        raw.quote_prefix
                    };
                    quote_prefixes[i] = qp;
                    in_quote = qp > 0;

                    match state {
                        BlockState::Outside => {
                            if raw.is_fence {
                                state = BlockState::RawCode;
                                active_open = Some(i);
                                active_open_ticks = raw.fence_ticks;
                            } else if projected.is_fence {
                                state = BlockState::QuotedCode;
                                active_open = Some(i);
                                active_open_ticks = projected.fence_ticks;
                            } else if projected.is_math_delim {
                                state = BlockState::Math;
                                active_open = Some(i);
                            } else if projected.is_heading {
                                headings.push(SourceLine::new(i));
                            }
                        }
                        BlockState::RawCode => {
                            let open = active_open.unwrap();
                            if raw.is_fence_close && raw.fence_ticks >= active_open_ticks {
                                for slot in &mut fences[open..=i] {
                                    *slot = Some((SourceLine::new(open), Some(SourceLine::new(i))));
                                }
                                state = BlockState::Outside;
                                active_open = None;
                                active_open_ticks = 0;
                            }
                        }
                        BlockState::QuotedCode => {
                            let open = active_open.unwrap();
                            if projected.is_fence_close
                                && projected.fence_ticks >= active_open_ticks
                            {
                                for slot in &mut fences[open..=i] {
                                    *slot = Some((SourceLine::new(open), Some(SourceLine::new(i))));
                                }
                                state = BlockState::Outside;
                                active_open = None;
                                active_open_ticks = 0;
                            }
                        }
                        BlockState::Math => {
                            let open = active_open.unwrap();
                            if projected.is_math_delim {
                                for slot in &mut maths[open..=i] {
                                    *slot = Some((SourceLine::new(open), Some(SourceLine::new(i))));
                                }
                                state = BlockState::Outside;
                                active_open = None;
                            }
                        }
                    }
                }

                if let Some(open) = active_open {
                    suppressed[open] = true;
                } else {
                    break;
                }
            }

            Self {
                lines,
                fences,
                maths,
                quote_prefixes,
                headings,
            }
        }

        fn fence_range(&self, target: SourceLine) -> Option<(SourceLine, Option<SourceLine>)> {
            self.fences.get(target.index()).copied().flatten()
        }

        fn fence_state(&self, target: SourceLine) -> (bool, bool) {
            match self.fence_range(target) {
                Some((_, Some(close))) if close == target => (false, true),
                Some(_) => (true, false),
                None => (false, false),
            }
        }

        fn math_range(&self, target: SourceLine) -> Option<(SourceLine, Option<SourceLine>)> {
            self.maths.get(target.index()).copied().flatten()
        }

        fn quote_prefix(&self, target: SourceLine) -> usize {
            self.quote_prefixes
                .get(target.index())
                .copied()
                .unwrap_or(0)
        }

        fn quote_depth(&self, target: SourceLine) -> usize {
            let idx = target.index();
            let Some(text) = self.lines.get(idx) else {
                return 0;
            };
            let qp = self.quote_prefixes[idx];
            text[..qp].bytes().filter(|&b| b == b'>').count()
        }

        fn is_line_blank(&self, idx: usize) -> bool {
            let text = &self.lines[idx];
            let qp = self.quote_prefixes[idx];
            text[qp..].trim().is_empty()
        }

        fn blank_range(&self, row: usize) -> Option<Range<usize>> {
            if row >= self.lines.len() || !self.is_line_blank(row) {
                return None;
            }
            let mut start = row;
            while start > 0 && self.is_line_blank(start - 1) {
                start -= 1;
            }
            let mut end = row + 1;
            while end < self.lines.len() && self.is_line_blank(end) {
                end += 1;
            }
            Some(start..end)
        }

        fn container_blank_range(&self, row: usize) -> Option<(Range<usize>, bool)> {
            if row >= self.lines.len() || !self.is_line_blank(row) {
                return None;
            }
            let depth = self.quote_depth(SourceLine::new(row));
            let mut start = row;
            while start > 0
                && self.is_line_blank(start - 1)
                && self.quote_depth(SourceLine::new(start - 1)) == depth
            {
                start -= 1;
            }
            let mut end = row + 1;
            while end < self.lines.len()
                && self.is_line_blank(end)
                && self.quote_depth(SourceLine::new(end)) == depth
            {
                end += 1;
            }
            let preceded = start > 0 && self.quote_depth(SourceLine::new(start - 1)) >= depth;
            Some((start..end, preceded))
        }

        fn heading_at_or_before(&self, line: SourceLine) -> Option<SourceLine> {
            let idx = self.headings.partition_point(|&h| h <= line);
            idx.checked_sub(1).map(|i| self.headings[i])
        }
    }

    pub(in crate::buffer) fn assert_matches(index: &StructureIndex, lines: &[String]) {
        let oracle = VecIndex::build(lines);
        assert_eq!(index.heading_count(), oracle.headings.len(), "{lines:?}");
        assert_eq!(
            index.heading_entries_in_range(0..index.heading_count()),
            oracle
                .headings
                .iter()
                .map(|&h| (h, oracle.quote_prefix(h)))
                .collect::<Vec<_>>(),
            "{lines:?}"
        );
        for row in 0..=lines.len() + 1 {
            let line = SourceLine::new(row);
            assert_eq!(
                index.heading_at_or_before(line),
                oracle.heading_at_or_before(line),
                "heading_at_or_before at {row}: {lines:?}"
            );
            assert_eq!(
                index.fence_range(line),
                oracle.fence_range(line),
                "fence_range at {row}: {lines:?}"
            );
            assert_eq!(
                index.fence_state(line),
                oracle.fence_state(line),
                "fence_state at {row}: {lines:?}"
            );
            assert_eq!(
                index.math_range(line),
                oracle.math_range(line),
                "math_range at {row}: {lines:?}"
            );
            assert_eq!(
                index.quote_prefix(line),
                oracle.quote_prefix(line),
                "quote_prefix at {row}: {lines:?}"
            );
            assert_eq!(
                index.quote_depth(line),
                oracle.quote_depth(line),
                "quote_depth at {row}: {lines:?}"
            );
            assert_eq!(
                index.blank_range(row),
                oracle.blank_range(row),
                "blank_range at {row}: {lines:?}"
            );
            assert_eq!(
                index.container_blank_range(row),
                oracle.container_blank_range(row),
                "container_blank_range at {row}: {lines:?}"
            );
        }
    }

    #[test]
    fn quoted_fences_math_and_unclosed_blocks_match_vec_oracle() {
        for text in [
            "",
            "```\n$$\n$$",
            "```\n$$\n$$\n```",
            "$$\n```\nx\n```\n$$",
            "> ```\n> $$\n> $$\n> ```\n$$\nx\n$$",
            "```\n> ```\n$$\n```\n$$\n> $$\n> $$",
            "```\n> ```\n$$\n> ```\n$$",
            "$$\n$$\n$$",
            "```\n```\n```",
            "$$\nunfinished",
            "> ```\n> unclosed",
        ] {
            let lines: Vec<String> = text.split('\n').map(str::to_owned).collect();
            assert_matches(&StructureIndex::new(&lines), &lines);
        }
    }

    #[test]
    fn ten_thousand_fixed_seed_splices_match_vec_oracle() {
        let fragments = [
            "",
            " ",
            "text",
            "# h",
            "  ## h2",
            "> ### q",
            "# ",
            "```",
            "  ```rust",
            "> ```",
            "$$",
            " $$ ",
            "> $$",
            "> ",
            ">",
            "> >",
            ">>",
            "> > $$",
            "``",
        ];
        let mut seed = 0x5eed_d002_u64;
        let mut random = || {
            seed = seed
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            (seed >> 32) as usize
        };
        let mut lines: Vec<String> = (0..150)
            .map(|_| fragments[random() % fragments.len()].into())
            .collect();
        let mut index = StructureIndex::new(&lines);
        for _ in 0..10_000 {
            let start = random() % (lines.len() + 1);
            let removed = (random() % 5).min(lines.len() - start);
            let added = (random() % 5).min(300 - (lines.len() - removed));
            let replacement: Vec<String> = (0..added)
                .map(|_| fragments[random() % fragments.len()].into())
                .collect();
            let before_headings = index.heading_entries_in_range(0..index.heading_count());
            lines.splice(start..start + removed, replacement);
            let outline_affected =
                index.splice(start..start + removed, &lines, start..start + added);
            assert_matches(&index, &lines);
            let after_headings = index.heading_entries_in_range(0..index.heading_count());
            if after_headings != before_headings {
                assert!(
                    outline_affected,
                    "headings changed from {before_headings:?} to {after_headings:?} without outline_affected"
                );
            }
        }
    }

    #[test]
    fn splice_reports_outline_affected_only_for_heading_boundary_or_line_shifts() {
        let mut lines: Vec<String> = vec!["# First".into(), "body".into(), "## Second".into()];
        let mut index = StructureIndex::new(&lines);

        // Single-line body edit: unaffected.
        lines[1] = "edited body".into();
        assert!(!index.splice(1..2, &lines, 1..2));

        // Body edit inserting a line while headings exist: affects line numbers.
        lines.splice(1..2, ["line a".into(), "line b".into()]);
        assert!(index.splice(1..2, &lines, 1..3));

        // Heading text edit: affected.
        lines[0] = "# First edited".into();
        assert!(index.splice(0..1, &lines, 0..1));

        // Fence insertion: affected.
        lines.splice(1..1, ["```".into()]);
        assert!(index.splice(1..1, &lines, 1..2));

        // Document without headings: inserting a body newline stays unaffected.
        let mut no_heading_lines: Vec<String> = vec!["alpha".into(), "beta".into()];
        let mut no_heading_index = StructureIndex::new(&no_heading_lines);
        no_heading_lines.splice(1..2, ["beta 1".into(), "beta 2".into()]);
        assert!(!no_heading_index.splice(1..2, &no_heading_lines, 1..3));
    }

    #[test]
    fn heading_entries_in_range_returns_requested_slice_and_clamps_bounds() {
        let lines: Vec<String> = vec![
            "# H0".into(),
            "body".into(),
            "> ## H1".into(),
            "### H2".into(),
            "#### H3".into(),
        ];
        let index = StructureIndex::new(&lines);
        assert_eq!(
            index.heading_entries_in_range(1..3),
            vec![(SourceLine::new(2), 2), (SourceLine::new(3), 0)]
        );
        assert_eq!(
            index.heading_entries_in_range(2..10),
            vec![(SourceLine::new(3), 0), (SourceLine::new(4), 0)]
        );
        assert!(index.heading_entries_in_range(4..10).is_empty());
        assert!(index.heading_entries_in_range(3..3).is_empty());
        #[allow(clippy::reversed_empty_ranges)]
        let inverted = index.heading_entries_in_range(3..2);
        assert!(inverted.is_empty());
    }

    #[test]
    fn cached_buffer_queries_splice_without_materializing_document() {
        let mut buffer = TextBuffer::from_str(
            &format!("```\n{}\n```\n$$\nx\n$$", "text\n".repeat(20_000)),
            None,
        );
        assert!(buffer.is_in_code_fence(SourceLine::new(10_000)));
        assert_eq!(buffer.full_line_materializations(), 0);
        buffer.record_single_line_edit(SourceLine::new(10_000), |line, _| *line = "$$".into());
        assert!(buffer.is_in_code_fence(SourceLine::new(10_000)));
        assert_eq!(buffer.full_line_materializations(), 0);
        assert_eq!(buffer.line_index().classified_lines(), 20_007);
        buffer.undo();
        assert!(buffer.is_in_code_fence(SourceLine::new(10_000)));
        buffer.redo();
        assert!(buffer.is_in_code_fence(SourceLine::new(10_000)));
        buffer.record_single_line_edit(SourceLine::new(0), |line, _| *line = "text".into());
        let lines: Vec<_> = buffer
            .source_lines()
            .map(|line| line.into_owned())
            .collect();
        let oracle = VecIndex::build(&lines);
        for row in [0, 10_000, buffer.line_count() - 1] {
            let row = SourceLine::new(row);
            assert_eq!(buffer.is_in_code_fence(row), oracle.fence_state(row).0);
        }
    }

    #[test]
    fn long_fences_require_matching_backtick_counts_in_paired_and_optimistic_modes() {
        // 1. Raw and quoted 4-tick blocks containing inner 3-tick lines match VecIndex oracle.
        for doc in [
            vec![
                "````markdown",
                "```rust",
                "let a = 1;",
                "```",
                "````",
                "after",
            ],
            vec![
                "> ````md", "> ```", "> quoted", "> ```", "> ````", "", "after",
            ],
            vec!["`````", "````", "still code", "``````", "# Heading"],
        ] {
            let lines: Vec<String> = doc.into_iter().map(str::to_string).collect();
            let index = StructureIndex::new(&lines);
            assert_matches(&index, &lines);
            assert!(!index.has_unclosed_blocks(), "{lines:?}");
        }

        // 2. Unclosed 4-tick fence above a closed 3-tick block:
        // paired mode neutralizes the unclosed 4-tick opener and preserves the 3-tick block;
        // optimistic mode treats the entire tail (including inner ```) as open code;
        // has_unclosed_blocks() detects the unclosed 4-tick fence.
        let unclosed_four: Vec<String> = vec![
            "````rust".into(),
            "line".into(),
            "```".into(),
            "inner".into(),
            "```".into(),
        ];
        let paired = StructureIndex::new(&unclosed_four);
        assert_matches(&paired, &unclosed_four);
        assert_eq!(paired.fence_range(SourceLine::new(0)), None);
        assert_eq!(
            paired.fence_range(SourceLine::new(3)),
            Some((SourceLine::new(2), Some(SourceLine::new(4))))
        );
        assert!(paired.has_unclosed_blocks());

        let opt = paired.optimistic();
        for row in 0..5 {
            assert_eq!(
                opt.fence_range(SourceLine::new(row)),
                Some((SourceLine::new(0), None)),
                "row {row}"
            );
        }

        // 3. Unclosed $$ before a closed 4-tick block containing a 3-tick fence converges cleanly.
        let nested_after_math: Vec<String> = vec![
            "$$".into(),
            "not closed".into(),
            "````".into(),
            "```".into(),
            "````".into(),
        ];
        let index_math = StructureIndex::new(&nested_after_math);
        assert_matches(&index_math, &nested_after_math);
        assert_eq!(
            index_math.fence_range(SourceLine::new(3)),
            Some((SourceLine::new(2), Some(SourceLine::new(4))))
        );
    }
}
