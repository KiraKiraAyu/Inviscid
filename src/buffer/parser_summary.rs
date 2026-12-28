#[cfg(test)]
use crate::markdown::structure::LineStructure;

/// Unidirectional prefix block state before scanning a line.
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub(crate) enum BlockState {
    #[default]
    Outside = 0,
    RawCode = 1,
    QuotedCode = 2,
    Math = 3,
}

impl BlockState {
    pub(crate) const COUNT: usize = 4;

    #[inline]
    pub(crate) const fn is_code(self) -> bool {
        matches!(self, Self::RawCode | Self::QuotedCode)
    }

    #[inline]
    pub(crate) const fn is_raw_code(self) -> bool {
        matches!(self, Self::RawCode)
    }

    #[inline]
    pub(crate) const fn is_math(self) -> bool {
        matches!(self, Self::Math)
    }

    #[inline]
    pub(crate) const fn from_usize(index: usize) -> Self {
        match index {
            1 => Self::RawCode,
            2 => Self::QuotedCode,
            3 => Self::Math,
            _ => Self::Outside,
        }
    }
}

/// Summary of transitions and opened/closed blocks across a line segment
/// when entered from a given incoming `BlockState`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct PrefixTransition {
    pub exit: BlockState,
    pub code_opens: u32,
    pub code_closes: u32,
    pub math_opens: u32,
    pub math_closes: u32,
    pub headings: u32,
}

impl PrefixTransition {
    #[inline]
    pub fn step_flags(
        &mut self,
        raw_is_fence: bool,
        raw_is_fence_close: bool,
        proj_is_fence: bool,
        proj_is_fence_close: bool,
        proj_is_math_delim: bool,
        proj_is_heading: bool,
    ) {
        match self.exit {
            BlockState::Outside => {
                if raw_is_fence {
                    self.exit = BlockState::RawCode;
                    self.code_opens += 1;
                } else if proj_is_fence {
                    self.exit = BlockState::QuotedCode;
                    self.code_opens += 1;
                } else if proj_is_math_delim {
                    self.exit = BlockState::Math;
                    self.math_opens += 1;
                } else if proj_is_heading {
                    self.headings += 1;
                }
            }
            BlockState::RawCode => {
                if raw_is_fence_close {
                    self.exit = BlockState::Outside;
                    self.code_closes += 1;
                }
            }
            BlockState::QuotedCode => {
                if proj_is_fence_close {
                    self.exit = BlockState::Outside;
                    self.code_closes += 1;
                }
            }
            BlockState::Math => {
                if proj_is_math_delim {
                    self.exit = BlockState::Outside;
                    self.math_closes += 1;
                }
            }
        }
    }
}

/// Pure prefix-only block-state monoid over a line segment (zero lookahead).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct PrefixSummary(pub [PrefixTransition; BlockState::COUNT]);

impl Default for PrefixSummary {
    fn default() -> Self {
        Self::neutral()
    }
}

impl PrefixSummary {
    pub const fn neutral() -> Self {
        Self([
            PrefixTransition {
                exit: BlockState::Outside,
                code_opens: 0,
                code_closes: 0,
                math_opens: 0,
                math_closes: 0,
                headings: 0,
            },
            PrefixTransition {
                exit: BlockState::RawCode,
                code_opens: 0,
                code_closes: 0,
                math_opens: 0,
                math_closes: 0,
                headings: 0,
            },
            PrefixTransition {
                exit: BlockState::QuotedCode,
                code_opens: 0,
                code_closes: 0,
                math_opens: 0,
                math_closes: 0,
                headings: 0,
            },
            PrefixTransition {
                exit: BlockState::Math,
                code_opens: 0,
                code_closes: 0,
                math_opens: 0,
                math_closes: 0,
                headings: 0,
            },
        ])
    }

    #[cfg(test)]
    pub fn line(raw: LineStructure, projected: LineStructure) -> Self {
        let mut summary = Self::neutral();
        summary.append_line_flags(
            raw.is_fence,
            raw.is_fence_close,
            projected.is_fence,
            projected.is_fence_close,
            projected.is_math_delim,
            projected.is_heading,
        );
        summary
    }

    #[inline]
    pub fn append_line_flags(
        &mut self,
        raw_is_fence: bool,
        raw_is_fence_close: bool,
        proj_is_fence: bool,
        proj_is_fence_close: bool,
        proj_is_math_delim: bool,
        proj_is_heading: bool,
    ) {
        for left in &mut self.0 {
            left.step_flags(
                raw_is_fence,
                raw_is_fence_close,
                proj_is_fence,
                proj_is_fence_close,
                proj_is_math_delim,
                proj_is_heading,
            );
        }
    }

    pub fn append(&mut self, other: &Self) {
        for left in &mut self.0 {
            let right = other.0[left.exit as usize];
            left.exit = right.exit;
            left.code_opens += right.code_opens;
            left.code_closes += right.code_closes;
            left.math_opens += right.math_opens;
            left.math_closes += right.math_closes;
            left.headings += right.headings;
        }
    }
}
