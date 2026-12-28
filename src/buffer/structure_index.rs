use super::parser_summary::{BlockState, PrefixSummary, PrefixTransition};
use super::{LineSource, SourceLine};
use crate::markdown::structure::classify;
use std::{cmp::Ordering, ops::Range, sync::Arc};
use sum_tree::{Bias, ContextLessSummary, Item, SeekTarget, SumTree};

const FLAG_RAW_BLANK: u8 = 1 << 0;
const FLAG_RAW_FENCE: u8 = 1 << 1;
const FLAG_RAW_FENCE_CLOSE: u8 = 1 << 2;
const FLAG_PROJ_BLANK: u8 = 1 << 3;
const FLAG_PROJ_FENCE: u8 = 1 << 4;
const FLAG_PROJ_FENCE_CLOSE: u8 = 1 << 5;
const FLAG_PROJ_MATH: u8 = 1 << 6;
const FLAG_PROJ_HEADING: u8 = 1 << 7;

const BOUNDARY_FLAGS: u8 = FLAG_RAW_FENCE | FLAG_PROJ_FENCE | FLAG_PROJ_MATH;
const FENCE_MATH_FLAGS: u8 = FLAG_RAW_FENCE
    | FLAG_RAW_FENCE_CLOSE
    | FLAG_PROJ_FENCE
    | FLAG_PROJ_FENCE_CLOSE
    | FLAG_PROJ_MATH;

const META_HAS_EXTRA: u32 = 1 << 8;
const QP_SHIFT: u32 = 9;
const QP_MASK: u32 = 0x3f;
const QD_SHIFT: u32 = 15;
const QD_MASK: u32 = 0x0f;
const TICKS_SHIFT: u32 = 19;
const TICKS_MASK: u32 = 0x07;
const BQP_SHIFT: u32 = 22;
const BQP_MASK: u32 = 0x3f;
const BQD_SHIFT: u32 = 28;
const BQD_MASK: u32 = 0x0f;

const CHUNK_MIN: usize = 32;
const CHUNK_TARGET: usize = 64;
const CHUNK_MAX: usize = CHUNK_TARGET + CHUNK_MIN;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct PackedRun {
    count: u32,
    meta: u32,
}

impl PackedRun {
    #[inline]
    fn flags(self) -> u8 {
        (self.meta & 0xff) as u8
    }

    #[inline]
    fn is_outline_marker(self) -> bool {
        (self.meta & ((BOUNDARY_FLAGS | FLAG_PROJ_HEADING) as u32)) != 0
    }

    #[inline]
    fn has_extra(self) -> bool {
        (self.meta & META_HAS_EXTRA) != 0
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ExtraLineMeta {
    fence_ticks: u16,
    quote_prefix: usize,
    quote_depth: usize,
    bare_quote_prefix: usize,
    bare_quote_depth: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct DecodedRun {
    count: u32,
    flags: u8,
    fence_ticks: u16,
    quote_prefix: usize,
    quote_depth: usize,
    bare_quote_prefix: usize,
    bare_quote_depth: usize,
}

impl DecodedRun {
    fn new(line: &str) -> Self {
        let raw = classify(line);
        let projected = if raw.quote_prefix == 0 {
            raw
        } else {
            classify(&line[raw.quote_prefix..])
        };
        let mut flags = 0u8;
        if raw.is_blank {
            flags |= FLAG_RAW_BLANK;
        }
        if raw.is_fence {
            flags |= FLAG_RAW_FENCE;
        }
        if raw.is_fence_close {
            flags |= FLAG_RAW_FENCE_CLOSE;
        }
        if projected.is_blank {
            flags |= FLAG_PROJ_BLANK;
        }
        if projected.is_fence {
            flags |= FLAG_PROJ_FENCE;
        }
        if projected.is_fence_close {
            flags |= FLAG_PROJ_FENCE_CLOSE;
        }
        if projected.is_math_delim {
            flags |= FLAG_PROJ_MATH;
        }
        if projected.is_heading {
            flags |= FLAG_PROJ_HEADING;
        }
        Self {
            count: 1,
            flags,
            // `raw.is_fence` and `raw.quote_prefix > 0` are mutually exclusive; when
            // `quote_prefix == 0`, `projected == raw`, so storing the max is lossless.
            fence_ticks: raw.fence_ticks.max(projected.fence_ticks),
            quote_prefix: raw.quote_prefix,
            quote_depth: raw.quote_depth,
            bare_quote_prefix: raw.bare_quote_prefix,
            bare_quote_depth: raw.bare_quote_depth,
        }
    }

    #[inline]
    fn raw_is_blank(&self) -> bool {
        (self.flags & FLAG_RAW_BLANK) != 0
    }

    #[inline]
    fn proj_is_blank(&self) -> bool {
        (self.flags & FLAG_PROJ_BLANK) != 0
    }

    #[inline]
    fn raw_is_fence(&self) -> bool {
        (self.flags & FLAG_RAW_FENCE) != 0
    }

    #[inline]
    fn raw_is_fence_close(&self) -> bool {
        (self.flags & FLAG_RAW_FENCE_CLOSE) != 0
    }

    #[inline]
    fn proj_is_fence(&self) -> bool {
        (self.flags & FLAG_PROJ_FENCE) != 0
    }

    #[inline]
    fn proj_is_fence_close(&self) -> bool {
        (self.flags & FLAG_PROJ_FENCE_CLOSE) != 0
    }

    #[inline]
    fn proj_is_math(&self) -> bool {
        (self.flags & FLAG_PROJ_MATH) != 0
    }

    #[inline]
    fn is_boundary(&self) -> bool {
        (self.flags & BOUNDARY_FLAGS) != 0
    }

    #[inline]
    fn is_heading(&self) -> bool {
        (self.flags & FLAG_PROJ_HEADING) != 0
    }

    #[inline]
    fn is_outline_marker(&self) -> bool {
        (self.flags & (BOUNDARY_FLAGS | FLAG_PROJ_HEADING)) != 0
    }

    #[inline]
    fn raw_fence_ticks(&self) -> u16 {
        if self.raw_is_fence() {
            self.fence_ticks
        } else {
            0
        }
    }

    #[inline]
    fn proj_fence_ticks(&self) -> u16 {
        if self.proj_is_fence() {
            self.fence_ticks
        } else {
            0
        }
    }

    #[inline]
    fn needs_extra(&self) -> bool {
        self.quote_prefix > QP_MASK as usize
            || self.quote_depth > QD_MASK as usize
            || self.fence_ticks > TICKS_MASK as u16
            || self.bare_quote_prefix > BQP_MASK as usize
            || self.bare_quote_depth > BQD_MASK as usize
    }

    #[inline]
    fn pack(&self) -> (PackedRun, Option<ExtraLineMeta>) {
        if self.needs_extra() {
            (
                PackedRun {
                    count: self.count,
                    meta: (self.flags as u32) | META_HAS_EXTRA,
                },
                Some(ExtraLineMeta {
                    fence_ticks: self.fence_ticks,
                    quote_prefix: self.quote_prefix,
                    quote_depth: self.quote_depth,
                    bare_quote_prefix: self.bare_quote_prefix,
                    bare_quote_depth: self.bare_quote_depth,
                }),
            )
        } else {
            let meta = (self.flags as u32)
                | ((self.quote_prefix as u32) << QP_SHIFT)
                | ((self.quote_depth as u32) << QD_SHIFT)
                | ((self.fence_ticks as u32) << TICKS_SHIFT)
                | ((self.bare_quote_prefix as u32) << BQP_SHIFT)
                | ((self.bare_quote_depth as u32) << BQD_SHIFT);
            (
                PackedRun {
                    count: self.count,
                    meta,
                },
                None,
            )
        }
    }

    #[inline]
    fn can_merge_with(&self, next: &Self) -> bool {
        !self.is_boundary()
            && !self.is_heading()
            && !(self.quote_prefix > 0 && self.bare_quote_prefix > 0)
            && !next.is_boundary()
            && !next.is_heading()
            && !(next.quote_prefix > 0 && next.bare_quote_prefix > 0)
            && self.flags == next.flags
            && self.quote_prefix == next.quote_prefix
            && self.quote_depth == next.quote_depth
            && self.bare_quote_prefix == next.bare_quote_prefix
            && self.bare_quote_depth == next.bare_quote_depth
            && self.count.checked_add(next.count).is_some()
    }

    fn runs(lines: impl Iterator<Item = Self>) -> impl Iterator<Item = Self> {
        let mut lines = lines.peekable();
        std::iter::from_fn(move || {
            let mut run = lines.next()?;
            while lines.peek().is_some_and(|next| run.can_merge_with(next)) {
                run.count += lines.next().unwrap().count;
            }
            Some(run)
        })
    }

    #[inline]
    fn neutralized(&self) -> Self {
        Self {
            count: 1,
            flags: self.flags & !FENCE_MATH_FLAGS,
            fence_ticks: 0,
            ..*self
        }
    }

    #[inline]
    fn effective_quote_prefix(&self, state: BlockState, in_quote: bool) -> usize {
        if state.is_raw_code() || self.raw_is_fence() {
            0
        } else if self.bare_quote_prefix > 0 && in_quote {
            self.bare_quote_prefix
        } else {
            self.quote_prefix
        }
    }

    #[inline]
    fn effective_quote_depth(&self, state: BlockState, in_quote: bool) -> usize {
        if state.is_raw_code() || self.raw_is_fence() {
            0
        } else if self.bare_quote_prefix > 0 && in_quote {
            self.bare_quote_depth
        } else {
            self.quote_depth
        }
    }

    #[cfg(test)]
    fn to_summary(self) -> StructureSummary {
        let mut summary = StructureSummary::default();
        summary.add_run(&self);
        summary
    }
}

#[inline]
fn push_merged_run(runs: &mut Vec<DecodedRun>, next: DecodedRun) {
    if let Some(last) = runs.last_mut()
        && last.can_merge_with(&next)
    {
        last.count += next.count;
    } else {
        runs.push(next);
    }
}

#[derive(Debug)]
struct ChunkData {
    runs: Box<[PackedRun]>,
    extras: Option<Box<[(u16, ExtraLineMeta)]>>,
}

#[derive(Clone, Debug)]
struct StructureChunk(Arc<ChunkData>);

impl StructureChunk {
    fn from_runs(runs: &[DecodedRun]) -> Self {
        let mut packed = Vec::with_capacity(runs.len());
        let mut extras = Vec::new();
        for (idx, run) in runs.iter().enumerate() {
            let (p, extra) = run.pack();
            packed.push(p);
            if let Some(extra) = extra {
                extras.push((idx as u16, extra));
            }
        }
        Self(Arc::new(ChunkData {
            runs: packed.into_boxed_slice(),
            extras: (!extras.is_empty()).then(|| extras.into_boxed_slice()),
        }))
    }

    fn chunks_from_runs(runs: &[DecodedRun]) -> Vec<Self> {
        let mut chunks = Vec::with_capacity(runs.len().div_ceil(CHUNK_TARGET));
        let mut rest = runs;
        while rest.len() > CHUNK_MAX {
            let (head, tail) = rest.split_at(CHUNK_TARGET);
            chunks.push(Self::from_runs(head));
            rest = tail;
        }
        if !rest.is_empty() {
            chunks.push(Self::from_runs(rest));
        }
        chunks
    }

    fn stream_chunks(iter: impl Iterator<Item = DecodedRun>) -> impl Iterator<Item = Self> {
        let mut buf = Vec::with_capacity(CHUNK_MAX + 1);
        let mut iter = iter.fuse();
        let mut done = false;
        std::iter::from_fn(move || {
            if done {
                return None;
            }
            while buf.len() <= CHUNK_MAX {
                match iter.next() {
                    Some(run) => buf.push(run),
                    None => {
                        done = true;
                        return (!buf.is_empty()).then(|| {
                            let chunk = Self::from_runs(&buf);
                            buf.clear();
                            chunk
                        });
                    }
                }
            }
            let chunk = Self::from_runs(&buf[..CHUNK_TARGET]);
            buf.drain(..CHUNK_TARGET);
            Some(chunk)
        })
    }

    #[inline]
    fn run_count(&self) -> usize {
        self.0.runs.len()
    }

    #[inline]
    fn packed_runs(&self) -> &[PackedRun] {
        &self.0.runs
    }

    #[inline]
    fn quote_flags(&self, idx: usize, packed: PackedRun) -> (bool, bool) {
        if !packed.has_extra() {
            (
                (packed.meta & (QP_MASK << QP_SHIFT)) != 0,
                (packed.meta & (BQP_MASK << BQP_SHIFT)) != 0,
            )
        } else {
            let run = self.decode(idx);
            (run.quote_prefix > 0, run.bare_quote_prefix > 0)
        }
    }

    #[inline]
    fn is_long_fence(&self, idx: usize, packed: PackedRun) -> bool {
        if !packed.has_extra() {
            (packed.meta & (4 << TICKS_SHIFT)) != 0
        } else {
            self.decode(idx).fence_ticks > 3
        }
    }

    #[inline]
    fn effective_quote_depth(
        &self,
        idx: usize,
        packed: PackedRun,
        state: BlockState,
        in_quote: bool,
    ) -> usize {
        if state.is_raw_code() || (packed.flags() & FLAG_RAW_FENCE) != 0 {
            return 0;
        }
        if !packed.has_extra() {
            let bqp = (packed.meta >> BQP_SHIFT) & BQP_MASK;
            if bqp > 0 && in_quote {
                ((packed.meta >> BQD_SHIFT) & BQD_MASK) as usize
            } else {
                ((packed.meta >> QD_SHIFT) & QD_MASK) as usize
            }
        } else {
            self.decode(idx).effective_quote_depth(state, in_quote)
        }
    }

    #[inline]
    fn inline_or_decoded_quote_prefix(&self, idx: usize, packed: PackedRun) -> usize {
        if !packed.has_extra() {
            ((packed.meta >> QP_SHIFT) & QP_MASK) as usize
        } else {
            self.decode(idx).quote_prefix
        }
    }

    #[inline]
    fn decode(&self, idx: usize) -> DecodedRun {
        let packed = self.0.runs[idx];
        let flags = (packed.meta & 0xff) as u8;
        if (packed.meta & META_HAS_EXTRA) != 0 {
            let extras = self
                .0
                .extras
                .as_deref()
                .expect("META_HAS_EXTRA requires extras table");
            let pos = extras
                .binary_search_by_key(&(idx as u16), |&(i, _)| i)
                .expect("missing extra metadata entry");
            let extra = extras[pos].1;
            DecodedRun {
                count: packed.count,
                flags,
                fence_ticks: extra.fence_ticks,
                quote_prefix: extra.quote_prefix,
                quote_depth: extra.quote_depth,
                bare_quote_prefix: extra.bare_quote_prefix,
                bare_quote_depth: extra.bare_quote_depth,
            }
        } else {
            DecodedRun {
                count: packed.count,
                flags,
                fence_ticks: ((packed.meta >> TICKS_SHIFT) & TICKS_MASK) as u16,
                quote_prefix: ((packed.meta >> QP_SHIFT) & QP_MASK) as usize,
                quote_depth: ((packed.meta >> QD_SHIFT) & QD_MASK) as usize,
                bare_quote_prefix: ((packed.meta >> BQP_SHIFT) & BQP_MASK) as usize,
                bare_quote_depth: ((packed.meta >> BQD_SHIFT) & BQD_MASK) as usize,
            }
        }
    }

    #[inline]
    fn iter_decoded(&self) -> impl Iterator<Item = DecodedRun> + '_ {
        (0..self.0.runs.len()).map(|idx| self.decode(idx))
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
    fn for_run(raw_is_fence: bool, has_quote_prefix: bool, has_bare_quote_prefix: bool) -> Self {
        if raw_is_fence {
            Self(0)
        } else if has_quote_prefix {
            Self(0b11_11_00_11)
        } else if has_bare_quote_prefix {
            Self(0b10_10_00_10)
        } else {
            Self(0)
        }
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

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct StructureSummary {
    lines: u32,
    parser: PrefixSummary,
    last_non_blank: [[u32; 2]; BlockState::COUNT],
    outline_markers: u32,
    long_fences: u32,
    fence_closes: u32,
    quote_flow: QuoteFlow,
}

impl StructureSummary {
    #[inline]
    fn add_run(&mut self, run: &DecodedRun) {
        let raw_is_blank = run.raw_is_blank();
        let proj_is_blank = run.proj_is_blank();
        let raw_is_fence = run.raw_is_fence();
        let has_quote_prefix = run.quote_prefix > 0;
        let has_bare_quote_prefix = run.bare_quote_prefix > 0;
        let new_lines = self.lines + run.count;

        if !has_bare_quote_prefix && !raw_is_blank && !proj_is_blank {
            self.last_non_blank = [[new_lines; 2]; BlockState::COUNT];
        } else if has_bare_quote_prefix || raw_is_blank != proj_is_blank {
            for state in 0..BlockState::COUNT {
                let mid_state = self.parser.0[state].exit as usize;
                let is_raw = BlockState::from_usize(mid_state).is_raw_code();
                for q in 0..2 {
                    let mid_q = self.quote_flow.out(state, q != 0);
                    let is_blank = if is_raw {
                        raw_is_blank
                    } else if has_bare_quote_prefix && !raw_is_fence {
                        mid_q
                    } else {
                        proj_is_blank
                    };
                    if !is_blank {
                        self.last_non_blank[state][q] = new_lines;
                    }
                }
            }
        }

        let run_qf = QuoteFlow::for_run(raw_is_fence, has_quote_prefix, has_bare_quote_prefix);
        self.quote_flow = if run_qf.0 == 0 {
            QuoteFlow(0)
        } else {
            self.quote_flow.compose(&self.parser, run_qf)
        };
        self.lines = new_lines;

        if run.is_outline_marker() {
            self.parser.append_line_flags(
                raw_is_fence,
                run.raw_is_fence_close(),
                run.proj_is_fence(),
                run.proj_is_fence_close(),
                run.proj_is_math(),
                run.is_heading(),
            );
            self.outline_markers += 1;
            if run.fence_ticks > 3 {
                self.long_fences += run.count;
            }
            if run.raw_is_fence_close() || run.proj_is_fence_close() {
                self.fence_closes += run.count;
            }
        }
    }
}

impl Item for StructureChunk {
    type Summary = StructureSummary;

    fn summary(&self, (): ()) -> StructureSummary {
        let mut total = StructureSummary::default();
        for run in self.iter_decoded() {
            total.add_run(&run);
        }
        total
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

struct Lines(u32);

impl<'a> SeekTarget<'a, StructureSummary, StructureSummary> for Lines {
    fn cmp(&self, location: &StructureSummary, (): ()) -> Ordering {
        Ord::cmp(&self.0, &location.lines)
    }
}

struct NonBlank(u32);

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

#[inline]
fn transition_counter(tr: PrefixTransition, kind: PrefixCounter) -> u32 {
    match kind {
        PrefixCounter::CodeOpen => tr.code_opens,
        PrefixCounter::CodeClose => tr.code_closes,
        PrefixCounter::MathOpen => tr.math_opens,
        PrefixCounter::MathClose => tr.math_closes,
        PrefixCounter::Heading => tr.headings,
    }
}

#[inline]
fn counter_value(summary: &StructureSummary, kind: PrefixCounter) -> u32 {
    transition_counter(summary.parser.0[BlockState::Outside as usize], kind)
}

#[inline]
fn step_transition(tr: &mut PrefixTransition, flags: u8) {
    tr.step_flags(
        (flags & FLAG_RAW_FENCE) != 0,
        (flags & FLAG_RAW_FENCE_CLOSE) != 0,
        (flags & FLAG_PROJ_FENCE) != 0,
        (flags & FLAG_PROJ_FENCE_CLOSE) != 0,
        (flags & FLAG_PROJ_MATH) != 0,
        (flags & FLAG_PROJ_HEADING) != 0,
    );
}

#[inline]
fn step_block_state(exit: BlockState, flags: u8) -> BlockState {
    if (flags & BOUNDARY_FLAGS) == 0 {
        return exit;
    }
    match exit {
        BlockState::Outside => {
            if (flags & FLAG_RAW_FENCE) != 0 {
                BlockState::RawCode
            } else if (flags & FLAG_PROJ_FENCE) != 0 {
                BlockState::QuotedCode
            } else if (flags & FLAG_PROJ_MATH) != 0 {
                BlockState::Math
            } else {
                BlockState::Outside
            }
        }
        BlockState::RawCode => {
            if (flags & FLAG_RAW_FENCE_CLOSE) != 0 {
                BlockState::Outside
            } else {
                BlockState::RawCode
            }
        }
        BlockState::QuotedCode => {
            if (flags & FLAG_PROJ_FENCE_CLOSE) != 0 {
                BlockState::Outside
            } else {
                BlockState::QuotedCode
            }
        }
        BlockState::Math => {
            if (flags & FLAG_PROJ_MATH) != 0 {
                BlockState::Outside
            } else {
                BlockState::Math
            }
        }
    }
}

#[inline]
fn eval_run_quote_blank(
    exit: BlockState,
    in_quote: bool,
    flags: u8,
    has_qp: bool,
    has_bqp: bool,
) -> (bool, bool) {
    let raw_is_fence = (flags & FLAG_RAW_FENCE) != 0;
    let is_blank = if exit.is_raw_code() {
        (flags & FLAG_RAW_BLANK) != 0
    } else if has_bqp && !raw_is_fence {
        in_quote
    } else {
        (flags & FLAG_PROJ_BLANK) != 0
    };
    let next_in_quote = if exit.is_raw_code() || raw_is_fence {
        false
    } else if has_qp {
        true
    } else if has_bqp {
        in_quote
    } else {
        false
    };
    (is_blank, next_in_quote)
}

struct PrefixSeek {
    kind: PrefixCounter,
    target: u32,
}

impl<'a> SeekTarget<'a, StructureSummary, StructureSummary> for PrefixSeek {
    fn cmp(&self, location: &StructureSummary, (): ()) -> Ordering {
        Ord::cmp(&self.target, &counter_value(location, self.kind))
    }
}

struct LongFenceSeek(u32);

impl<'a> SeekTarget<'a, StructureSummary, StructureSummary> for LongFenceSeek {
    fn cmp(&self, location: &StructureSummary, (): ()) -> Ordering {
        Ord::cmp(&self.0, &location.long_fences)
    }
}

struct FenceCloseSeek(u32);

impl<'a> SeekTarget<'a, StructureSummary, StructureSummary> for FenceCloseSeek {
    fn cmp(&self, location: &StructureSummary, (): ()) -> Ordering {
        Ord::cmp(&self.0, &location.fence_closes)
    }
}

fn locate_transition(
    tree: &SumTree<StructureChunk>,
    line_idx: usize,
) -> Option<(PrefixTransition, PrefixTransition)> {
    if line_idx >= tree.summary().lines as usize {
        return None;
    }
    let target = line_idx as u32;
    let mut cursor = tree.cursor::<StructureSummary>(());
    cursor.seek(&Lines(target), Bias::Right);
    let chunk = cursor.item()?;
    let start = cursor.start();
    let mut lines = start.lines;
    let mut tr = start.parser.0[BlockState::Outside as usize];
    for &packed in chunk.packed_runs() {
        let next_lines = lines + packed.count;
        if packed.is_outline_marker() {
            let before = tr;
            step_transition(&mut tr, packed.flags());
            if target < next_lines {
                return Some((before, tr));
            }
        } else if target < next_lines {
            return Some((tr, tr));
        }
        lines = next_lines;
    }
    None
}

fn locate_quote_context(
    tree: &SumTree<StructureChunk>,
    line_idx: usize,
) -> Option<(BlockState, bool, DecodedRun)> {
    if line_idx >= tree.summary().lines as usize {
        return None;
    }
    let target = line_idx as u32;
    let mut cursor = tree.cursor::<StructureSummary>(());
    cursor.seek(&Lines(target), Bias::Right);
    let chunk = cursor.item()?;
    let start = cursor.start();
    let mut lines = start.lines;
    let mut exit = start.parser.0[BlockState::Outside as usize].exit;
    let mut in_quote = start.quote_flow.out(BlockState::Outside as usize, false);
    for (idx, &packed) in chunk.packed_runs().iter().enumerate() {
        let next_lines = lines + packed.count;
        if target < next_lines {
            return Some((exit, in_quote, chunk.decode(idx)));
        }
        let flags = packed.flags();
        let (has_qp, has_bqp) = chunk.quote_flags(idx, packed);
        (_, in_quote) = eval_run_quote_blank(exit, in_quote, flags, has_qp, has_bqp);
        exit = step_block_state(exit, flags);
        lines = next_lines;
    }
    None
}

fn fence_counts_before(tree: &SumTree<StructureChunk>, line_idx: usize) -> Option<(u32, u32)> {
    if line_idx >= tree.summary().lines as usize {
        return None;
    }
    let target = line_idx as u32;
    let mut cursor = tree.cursor::<StructureSummary>(());
    cursor.seek(&Lines(target), Bias::Right);
    let chunk = cursor.item()?;
    let start = cursor.start();
    let mut lines = start.lines;
    let mut long_fences = start.long_fences;
    let mut fence_closes = start.fence_closes;
    for (idx, &packed) in chunk.packed_runs().iter().enumerate() {
        let next_lines = lines + packed.count;
        if target < next_lines {
            return Some((long_fences, fence_closes));
        }
        if packed.is_outline_marker() {
            if chunk.is_long_fence(idx, packed) {
                long_fences += packed.count;
            }
            if (packed.flags() & (FLAG_RAW_FENCE_CLOSE | FLAG_PROJ_FENCE_CLOSE)) != 0 {
                fence_closes += packed.count;
            }
        }
        lines = next_lines;
    }
    None
}

/// Paired O(log N) index of fenced code blocks, math blocks, quote prefixes,
/// and blank separator runs. Unclosed opening delimiters are neutralized so
/// only closed blocks take effect.
#[derive(Clone, Debug)]
pub(crate) struct StructureIndex {
    tree: SumTree<StructureChunk>,
    effective_tree: Option<SumTree<StructureChunk>>,
    suppressed_line: Option<usize>,
    #[cfg(test)]
    pub(super) classified_lines: usize,
}

fn seek_counter_in(
    tree: &SumTree<StructureChunk>,
    kind: PrefixCounter,
    ordinal: u32,
) -> SourceLine {
    let mut cursor = tree.cursor::<StructureSummary>(());
    cursor.seek(
        &PrefixSeek {
            kind,
            target: ordinal,
        },
        Bias::Right,
    );
    let Some(chunk) = cursor.item() else {
        return SourceLine::new(tree.summary().lines as usize);
    };
    let start = cursor.start();
    let mut lines = start.lines;
    let mut tr = start.parser.0[BlockState::Outside as usize];
    for &packed in chunk.packed_runs() {
        if packed.is_outline_marker() {
            step_transition(&mut tr, packed.flags());
            if transition_counter(tr, kind) > ordinal {
                return SourceLine::new(lines as usize);
            }
        }
        lines += packed.count;
    }
    SourceLine::new(tree.summary().lines as usize)
}

fn neutralize_line(tree: &SumTree<StructureChunk>, line_idx: usize) -> SumTree<StructureChunk> {
    let mut cursor = tree.cursor::<StructureSummary>(());
    let mut next = cursor.slice(&Lines(line_idx as u32), Bias::Right);
    if let Some(chunk) = cursor.item() {
        let mut line_pos = cursor.start().lines as usize;
        let mut runs = Vec::with_capacity(chunk.run_count() + 2);
        for run in chunk.iter_decoded() {
            let run_end = line_pos + run.count as usize;
            if line_idx >= line_pos && line_idx < run_end {
                let prefix_count = line_idx - line_pos;
                if prefix_count > 0 {
                    push_merged_run(
                        &mut runs,
                        DecodedRun {
                            count: prefix_count as u32,
                            ..run
                        },
                    );
                }
                push_merged_run(&mut runs, run.neutralized());
                let suffix_count = run_end - (line_idx + 1);
                if suffix_count > 0 {
                    push_merged_run(
                        &mut runs,
                        DecodedRun {
                            count: suffix_count as u32,
                            ..run
                        },
                    );
                }
            } else {
                push_merged_run(&mut runs, run);
            }
            line_pos = run_end;
        }
        next.extend(StructureChunk::chunks_from_runs(&runs), ());
        cursor.next();
    }
    next.append(cursor.suffix(), ());
    next
}

fn resolve_tree(
    tree: &SumTree<StructureChunk>,
    suppressed_line: Option<usize>,
    allow_unclosed: bool,
) -> Option<SumTree<StructureChunk>> {
    let suppressed = suppressed_line.filter(|&idx| idx < tree.summary().lines as usize);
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
            let Some((base_long, _)) = fence_counts_before(&current, scan_from) else {
                break;
            };
            if base_long >= current.summary().long_fences {
                break;
            }
            let mut lf_cursor = current.cursor::<StructureSummary>(());
            lf_cursor.seek(&LongFenceSeek(base_long), Bias::Right);
            let Some(chunk) = lf_cursor.item() else {
                break;
            };
            let start = lf_cursor.start();
            let mut lines = start.lines;
            let mut exit = start.parser.0[BlockState::Outside as usize].exit;
            let mut long_fences = start.long_fences;
            let mut found = None;
            for (idx, &packed) in chunk.packed_runs().iter().enumerate() {
                let start_line = lines;
                let entering_state = exit;
                if packed.is_outline_marker() {
                    let flags = packed.flags();
                    exit = step_block_state(exit, flags);
                    if chunk.is_long_fence(idx, packed) {
                        long_fences += packed.count;
                    }
                    if long_fences > base_long {
                        found = Some((start_line, entering_state, chunk.decode(idx)));
                        break;
                    }
                }
                lines += packed.count;
            }
            drop(lf_cursor);
            let Some((open_line, entering_state, item)) = found else {
                break;
            };
            let open_idx = open_line as usize;

            let open_spec = if entering_state == BlockState::Outside {
                if item.raw_fence_ticks() > 3 {
                    Some((true, item.raw_fence_ticks()))
                } else if !item.raw_is_fence() && item.proj_fence_ticks() > 3 {
                    Some((false, item.proj_fence_ticks()))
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

            let total_closes = current.summary().fence_closes;
            let mut target_close =
                fence_counts_before(&current, open_idx + 1).map_or(total_closes, |(_, c)| c);
            let mut matched_close = None;
            let mut shorter_closes = Vec::new();
            while target_close < total_closes {
                let mut close_cursor = current.cursor::<StructureSummary>(());
                close_cursor.seek(&FenceCloseSeek(target_close), Bias::Right);
                let Some(chunk) = close_cursor.item() else {
                    break;
                };
                let start = close_cursor.start();
                let mut lines = start.lines;
                let mut fence_closes = start.fence_closes;
                let mut found_close = None;
                for (idx, &packed) in chunk.packed_runs().iter().enumerate() {
                    let start_line = lines as usize;
                    if (packed.flags() & (FLAG_RAW_FENCE_CLOSE | FLAG_PROJ_FENCE_CLOSE)) != 0 {
                        fence_closes += packed.count;
                        if fence_closes > target_close {
                            found_close = Some((start_line, chunk.decode(idx)));
                            break;
                        }
                    }
                    lines += packed.count;
                }
                drop(close_cursor);
                let Some((c_idx, c_run)) = found_close else {
                    break;
                };
                let is_close = if is_raw {
                    c_run.raw_is_fence_close()
                } else {
                    c_run.proj_is_fence_close()
                };
                if is_close {
                    let close_ticks = if is_raw {
                        c_run.raw_fence_ticks()
                    } else {
                        c_run.proj_fence_ticks()
                    };
                    if close_ticks >= open_ticks {
                        matched_close = Some(c_idx);
                        break;
                    }
                    shorter_closes.push(c_idx);
                }
                target_close += 1;
            }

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
            StructureChunk::stream_chunks(DecodedRun::runs(
                source.source_lines().map(|line| DecodedRun::new(&line)),
            )),
            (),
        );
        let suppressed_line = suppressed_line.filter(|&idx| idx < tree.summary().lines as usize);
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
        self.tree.summary().lines as usize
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

    fn active_tree(&self) -> &SumTree<StructureChunk> {
        self.effective_tree.as_ref().unwrap_or(&self.tree)
    }

    pub(crate) fn heading_count(&self) -> usize {
        self.active_tree().summary().parser.0[BlockState::Outside as usize].headings as usize
    }

    pub(crate) fn heading_entry_at_or_before(
        &self,
        line: SourceLine,
    ) -> Option<(usize, SourceLine)> {
        if self.len() == 0 {
            return None;
        }
        let target = line.index().min(self.len() - 1);
        let (_, after) = locate_transition(self.active_tree(), target)?;
        let count_through_line = after.headings;
        if count_through_line == 0 {
            return None;
        }
        let ordinal = count_through_line - 1;
        Some((
            ordinal as usize,
            self.seek_counter(PrefixCounter::Heading, ordinal),
        ))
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
        cursor.seek(
            &PrefixSeek {
                kind: PrefixCounter::Heading,
                target: start as u32,
            },
            Bias::Right,
        );
        let mut ordinal = start as u32;
        let end = end as u32;
        while ordinal < end {
            let Some(chunk) = cursor.item() else {
                break;
            };
            let start_sum = cursor.start();
            let mut lines = start_sum.lines;
            let mut tr = start_sum.parser.0[BlockState::Outside as usize];
            for (idx, &packed) in chunk.packed_runs().iter().enumerate() {
                let start_line = lines as usize;
                if packed.is_outline_marker() {
                    step_transition(&mut tr, packed.flags());
                    let headings_so_far = tr.headings;
                    if headings_so_far > ordinal {
                        entries.push((
                            SourceLine::new(start_line),
                            chunk.inline_or_decoded_quote_prefix(idx, packed),
                        ));
                        ordinal = headings_so_far;
                        if ordinal >= end {
                            break;
                        }
                    }
                }
                lines += packed.count;
            }
            cursor.next();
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
        let old_len = self.len();
        let mut cursor = self.tree.cursor::<StructureSummary>(());
        let mut prefix_runs = Vec::new();
        let mut suffix_runs = Vec::new();
        let removed_markers: u32;

        let mut tree = if old_len == 0 {
            removed_markers = 0;
            SumTree::new(())
        } else if old.start == old_len {
            let tree = cursor.slice(&Lines((old_len - 1) as u32), Bias::Right);
            if let Some(last_chunk) = cursor.item() {
                prefix_runs.extend(last_chunk.iter_decoded());
                cursor.next();
            }
            removed_markers = 0;
            tree
        } else {
            let tree = cursor.slice(&Lines(old.start as u32), Bias::Right);
            let mut line_pos = cursor.start().lines as usize;
            let mut start_markers = cursor.start().outline_markers;
            if let Some(start_chunk) = cursor.item() {
                for run in start_chunk.iter_decoded() {
                    let run_start = line_pos;
                    let run_end = run_start + run.count as usize;
                    if run_end <= old.start {
                        prefix_runs.push(run);
                        if run.is_outline_marker() {
                            start_markers += 1;
                        }
                        line_pos = run_end;
                    } else {
                        if run_start < old.start {
                            prefix_runs.push(DecodedRun {
                                count: (old.start - run_start) as u32,
                                ..run
                            });
                        }
                        break;
                    }
                }
            }

            cursor.seek_forward(&Lines(old.end as u32), Bias::Right);
            let mut line_pos = cursor.start().lines as usize;
            let mut end_markers = cursor.start().outline_markers;
            if let Some(end_chunk) = cursor.item() {
                for run in end_chunk.iter_decoded() {
                    let run_start = line_pos;
                    let run_end = run_start + run.count as usize;
                    if run_end <= old.end {
                        if run.is_outline_marker() {
                            end_markers += 1;
                        }
                    } else if run_start < old.end {
                        suffix_runs.push(DecodedRun {
                            count: (run_end - old.end) as u32,
                            ..run
                        });
                    } else {
                        suffix_runs.push(run);
                    }
                    line_pos = run_end;
                }
                cursor.next();
            }
            removed_markers = end_markers - start_markers;
            tree
        };

        let mut combined = prefix_runs;
        let mut new_has_marker = false;
        for run in DecodedRun::runs(new.clone().map(|line| {
            let decoded = DecodedRun::new(&source.source_line(SourceLine::new(line)));
            new_has_marker |= decoded.is_outline_marker();
            decoded
        })) {
            push_merged_run(&mut combined, run);
        }
        for run in suffix_runs {
            push_merged_run(&mut combined, run);
        }
        if combined.len() < CHUNK_MIN
            && let Some(next_chunk) = cursor.item()
        {
            for run in next_chunk.iter_decoded() {
                push_merged_run(&mut combined, run);
            }
            cursor.next();
        }
        tree.extend(StructureChunk::chunks_from_runs(&combined), ());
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

    fn seek_counter(&self, kind: PrefixCounter, ordinal: u32) -> SourceLine {
        seek_counter_in(self.active_tree(), kind, ordinal)
    }

    pub(crate) fn fence_range(&self, line: SourceLine) -> Option<(SourceLine, Option<SourceLine>)> {
        let tree = self.active_tree();
        let (before, after) = locate_transition(tree, line.index())?;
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
        let tree = self.active_tree();
        let (before, after) = locate_transition(tree, line.index())?;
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
        let Some((before, after)) = locate_transition(self.active_tree(), line.index()) else {
            return (false, false);
        };
        if after.code_opens > before.code_opens {
            (true, false)
        } else if before.exit.is_code() {
            if after.code_closes > before.code_closes {
                (false, true)
            } else {
                (true, false)
            }
        } else {
            (false, false)
        }
    }

    pub(crate) fn quote_prefix(&self, line: SourceLine) -> usize {
        let Some((state, in_quote, run)) = locate_quote_context(self.active_tree(), line.index())
        else {
            return 0;
        };
        run.effective_quote_prefix(state, in_quote)
    }

    pub(crate) fn quote_depth(&self, line: SourceLine) -> usize {
        let Some((state, in_quote, run)) = locate_quote_context(self.active_tree(), line.index())
        else {
            return 0;
        };
        run.effective_quote_depth(state, in_quote)
    }

    pub(crate) fn is_in_code_block_after(&self, line: SourceLine) -> bool {
        let Some((_, after)) = locate_transition(self.active_tree(), line.index()) else {
            return false;
        };
        after.exit.is_code()
    }

    pub(crate) fn blank_range(&self, row: usize) -> Option<Range<usize>> {
        if row >= self.len() {
            return None;
        }
        let row_u32 = row as u32;
        let tree = self.active_tree();
        let mut cursor = tree.cursor::<StructureSummary>(());
        cursor.seek(&Lines(row_u32), Bias::Right);
        let chunk = cursor.item()?;
        let start_sum = cursor.start();
        let mut lines = start_sum.lines;
        let mut exit = start_sum.parser.0[BlockState::Outside as usize].exit;
        let mut in_quote = start_sum
            .quote_flow
            .out(BlockState::Outside as usize, false);
        let mut last_non_blank = start_sum.last_non_blank[BlockState::Outside as usize][0];
        let mut start = None;
        let mut found_end = None;
        for (idx, &packed) in chunk.packed_runs().iter().enumerate() {
            let run_start = lines;
            let run_end = run_start + packed.count;
            let flags = packed.flags();
            let (has_qp, has_bqp) = chunk.quote_flags(idx, packed);
            let (is_blank, next_in_quote) =
                eval_run_quote_blank(exit, in_quote, flags, has_qp, has_bqp);
            if !is_blank {
                last_non_blank = run_end;
            }
            if start.is_none() {
                if row_u32 < run_end {
                    if last_non_blank > row_u32 {
                        return None;
                    }
                    start = Some(last_non_blank as usize);
                }
            } else if !is_blank {
                found_end = Some(run_start as usize);
                break;
            }
            exit = step_block_state(exit, flags);
            in_quote = next_in_quote;
            lines = run_end;
        }
        let start = start?;
        let end = if let Some(end) = found_end {
            end
        } else {
            cursor.next();
            if cursor.item().is_none() {
                self.len()
            } else {
                cursor.seek_forward(&NonBlank(row_u32 + 1), Bias::Right);
                if let Some(next_chunk) = cursor.item() {
                    let next_sum = cursor.start();
                    let mut lines = next_sum.lines;
                    let mut exit = next_sum.parser.0[BlockState::Outside as usize].exit;
                    let mut in_quote = next_sum.quote_flow.out(BlockState::Outside as usize, false);
                    let mut end_line = self.len();
                    for (idx, &packed) in next_chunk.packed_runs().iter().enumerate() {
                        let run_start = lines;
                        let flags = packed.flags();
                        let (has_qp, has_bqp) = next_chunk.quote_flags(idx, packed);
                        let (is_blank, next_in_quote) =
                            eval_run_quote_blank(exit, in_quote, flags, has_qp, has_bqp);
                        if !is_blank {
                            end_line = run_start as usize;
                            break;
                        }
                        exit = step_block_state(exit, flags);
                        in_quote = next_in_quote;
                        lines += packed.count;
                    }
                    end_line
                } else {
                    self.len()
                }
            }
        };
        Some(start..end)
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
        cursor.seek(&Lines(row as u32), Bias::Right);
        let chunk = cursor.item()?;
        let start_sum = cursor.start();
        let chunk_start = start_sum.lines as usize;
        let mut lines = chunk_start;
        let mut exit = start_sum.parser.0[BlockState::Outside as usize].exit;
        let mut in_quote = start_sum
            .quote_flow
            .out(BlockState::Outside as usize, false);

        let mut in_blank = false;
        let mut blank_depth = 0usize;
        let mut blank_start = 0usize;
        let mut found: Option<(usize, usize, usize)> = None;
        let mut stopped_forward = false;

        for (idx, &packed) in chunk.packed_runs().iter().enumerate() {
            let run_start = lines;
            let run_end = run_start + packed.count as usize;
            let flags = packed.flags();
            let (has_qp, has_bqp) = chunk.quote_flags(idx, packed);
            let (is_blank, next_in_quote) =
                eval_run_quote_blank(exit, in_quote, flags, has_qp, has_bqp);

            if let Some((depth, _, ref mut end)) = found {
                if is_blank && chunk.effective_quote_depth(idx, packed, exit, in_quote) == depth {
                    *end = run_end;
                } else {
                    stopped_forward = true;
                    break;
                }
            } else {
                if is_blank {
                    let d = chunk.effective_quote_depth(idx, packed, exit, in_quote);
                    if !in_blank || blank_depth != d {
                        in_blank = true;
                        blank_depth = d;
                        blank_start = run_start;
                    }
                } else {
                    in_blank = false;
                }
                if row < run_end {
                    if !in_blank {
                        return None;
                    }
                    found = Some((blank_depth, blank_start, run_end));
                }
            }

            exit = step_block_state(exit, flags);
            in_quote = next_in_quote;
            lines = run_end;
        }

        let (depth, mut start, mut end) = found?;

        if start == chunk_start {
            while start > 0 {
                let mut prev_cursor = tree.cursor::<StructureSummary>(());
                prev_cursor.seek(&Lines((start - 1) as u32), Bias::Right);
                let Some(prev_chunk) = prev_cursor.item() else {
                    break;
                };
                let prev_sum = prev_cursor.start();
                let prev_chunk_start = prev_sum.lines as usize;
                let mut prev_lines = prev_chunk_start;
                let mut prev_exit = prev_sum.parser.0[BlockState::Outside as usize].exit;
                let mut prev_in_quote =
                    prev_sum.quote_flow.out(BlockState::Outside as usize, false);
                let mut tail_start: Option<usize> = None;
                for (idx, &packed) in prev_chunk.packed_runs().iter().enumerate() {
                    let rs = prev_lines;
                    let flags = packed.flags();
                    let (has_qp, has_bqp) = prev_chunk.quote_flags(idx, packed);
                    let (is_blank, next_in_quote) =
                        eval_run_quote_blank(prev_exit, prev_in_quote, flags, has_qp, has_bqp);
                    if is_blank
                        && prev_chunk.effective_quote_depth(idx, packed, prev_exit, prev_in_quote)
                            == depth
                    {
                        if tail_start.is_none() {
                            tail_start = Some(rs);
                        }
                    } else {
                        tail_start = None;
                    }
                    prev_exit = step_block_state(prev_exit, flags);
                    prev_in_quote = next_in_quote;
                    prev_lines += packed.count as usize;
                }
                if let Some(ts) = tail_start {
                    start = ts;
                    if ts != prev_chunk_start {
                        break;
                    }
                } else {
                    break;
                }
            }
        }

        while !stopped_forward && end < self.len() {
            cursor.next();
            let Some(next_chunk) = cursor.item() else {
                break;
            };
            let next_sum = cursor.start();
            let mut next_lines = next_sum.lines as usize;
            let mut next_exit = next_sum.parser.0[BlockState::Outside as usize].exit;
            let mut next_in_quote = next_sum.quote_flow.out(BlockState::Outside as usize, false);
            for (idx, &packed) in next_chunk.packed_runs().iter().enumerate() {
                let rs = next_lines;
                let re = rs + packed.count as usize;
                let flags = packed.flags();
                let (has_qp, has_bqp) = next_chunk.quote_flags(idx, packed);
                let (is_blank, next_iq) =
                    eval_run_quote_blank(next_exit, next_in_quote, flags, has_qp, has_bqp);
                if is_blank
                    && next_chunk.effective_quote_depth(idx, packed, next_exit, next_in_quote)
                        == depth
                {
                    end = re;
                } else {
                    stopped_forward = true;
                    break;
                }
                next_exit = step_block_state(next_exit, flags);
                next_in_quote = next_iq;
                next_lines = re;
            }
        }

        let preceded_by_content =
            start > 0 && (depth == 0 || self.quote_depth(SourceLine::new(start - 1)) >= depth);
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
        assert_eq!(std::mem::size_of::<PackedRun>(), 8);
        assert_eq!(std::mem::size_of::<StructureChunk>(), 8);
        assert!(std::mem::size_of::<StructureSummary>() <= 160);
    }

    #[test]
    fn add_run_matches_add_summary_for_all_line_variants() {
        let samples = [
            "",
            "   ",
            "paragraph",
            "# heading",
            "## heading 2",
            "> quote",
            "> ",
            ">",
            "> > nested",
            ">>",
            "> # quoted heading",
            "```rust",
            "```",
            "````md",
            "> ```",
            "$$",
            "> $$",
        ];
        let mut via_add_run = StructureSummary::default();
        let mut via_add_summary = StructureSummary::default();
        for sample in samples {
            let run = DecodedRun::new(sample);
            via_add_run.add_run(&run);
            via_add_summary.add_summary(&run.to_summary());
            assert_eq!(via_add_run, via_add_summary, "mismatch on {sample:?}");
        }
    }

    #[test]
    fn extra_line_meta_handles_deep_quotes_and_long_fences_losslessly() {
        let deep_quote = format!("{}> text", "> ".repeat(20));
        let deep_bare = ">".repeat(20);
        let long_open = format!("{}rust", "`".repeat(12));
        let long_close = "`".repeat(12);
        let short_close = "`".repeat(9);
        let mut lines = vec![
            deep_quote,
            deep_bare,
            format!("{}# quoted deep heading", "> ".repeat(20)),
            long_open,
            short_close,
            "inside".to_string(),
            long_close,
            "after".to_string(),
        ];
        let mut index = StructureIndex::new(&lines);
        assert_matches(&index, &lines);

        let deeper = format!("{}deepest", "> ".repeat(25));
        lines.splice(1..2, [deeper]);
        index.splice(1..2, &lines, 1..2);
        assert_matches(&index, &lines);
    }

    #[test]
    fn streaming_stress_pattern_keeps_chunk_count_and_memory_compact() {
        let make_section = |i: usize| -> Vec<String> {
            vec![
                format!("## Section {i}: Performance & Layout Benchmark"),
                String::new(),
                format!("Paragraph {i} with **bold** and `code`."),
                format!("这里是第 {i} 节的中文测试段落。"),
                String::new(),
                format!("### {i}.1 Task Checklist"),
                String::new(),
                format!("- [x] Init #{i}"),
                "- [ ] Verify".into(),
                "- [ ] Profile".into(),
                String::new(),
                format!("> Note {i}: Incremental parsing."),
                String::new(),
                "| Metric | Target | Observed | Status |".into(),
                "| :--- | :---: | ---: | :--- |".into(),
                "| Frame | < 8.3ms | 2.1ms | Pass |".into(),
                "| Mem | < 512MB | 121MB | Pass |".into(),
                String::new(),
                "```python".into(),
                "def f(x):".into(),
                "    return x + 1".into(),
                "```".into(),
                String::new(),
                "$$".into(),
                "\\sum x_i".into(),
                "$$".into(),
                String::new(),
                "plain line 1".into(),
                "plain line 2".into(),
                String::new(),
            ]
        };

        let mut all_lines = Vec::with_capacity(30_000);
        for i in 0..1_000 {
            all_lines.extend(make_section(i));
        }
        assert_eq!(all_lines.len(), 30_000);

        let mut streaming = Vec::new();
        let mut index = StructureIndex::new(&streaming);
        let chunk_size = 1_700;
        let mut pos = 0;
        while pos < all_lines.len() {
            let end = (pos + chunk_size).min(all_lines.len());
            let old_len = streaming.len();
            streaming.extend_from_slice(&all_lines[pos..end]);
            let new_len = streaming.len();
            index.splice(old_len..old_len, &streaming, old_len..new_len);
            pos = end;
        }

        assert_eq!(index.len(), 30_000);
        assert_eq!(index.heading_count(), 2_000);
        let chunk_count = index.tree.iter().count();
        assert!(
            chunk_count <= 350,
            "expected <= 350 chunks for 30k stress lines, got {chunk_count}"
        );

        let oracle = VecIndex::build(&all_lines);
        for row in (0..all_lines.len()).step_by(7) {
            let line = SourceLine::new(row);
            assert_eq!(index.fence_range(line), oracle.fence_range(line));
            assert_eq!(index.math_range(line), oracle.math_range(line));
            assert_eq!(index.quote_prefix(line), oracle.quote_prefix(line));
            assert_eq!(index.blank_range(row), oracle.blank_range(row));
            assert_eq!(
                index.heading_at_or_before(line),
                oracle.heading_at_or_before(line)
            );
        }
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
