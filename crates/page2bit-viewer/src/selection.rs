//! Multi-selection state for pages in the thumbnail sidebar.
//!
//! The selection is a set of session page indices plus an optional anchor for
//! Shift-click ranges. All state transitions are pure and unit-tested.

use std::collections::BTreeSet;

/// Index mapping for a single-page move `from -> to` (`PageSet::move_page`
/// semantics): the moved page lands at `to` and pages strictly between `from`
/// and `to` shift by one. Shared by selection/anchor tracking and the
/// current-page adjustment after a reorder.
pub fn moved_index(from: usize, to: usize, index: usize) -> usize {
    if index == from {
        to
    } else if from < to && index > from && index <= to {
        index - 1
    } else if from > to && index >= to && index < from {
        index + 1
    } else {
        index
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PageSelection {
    selected: BTreeSet<usize>,
    anchor: Option<usize>,
}

impl PageSelection {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn selected(&self) -> &BTreeSet<usize> {
        &self.selected
    }

    /// Apply a click on `index`.
    ///
    /// - Shift-click selects the inclusive range from the anchor to `index`
    ///   (the anchor is kept; without an anchor only `index` is selected).
    ///   Shift takes precedence over Ctrl.
    /// - Ctrl-click toggles `index` and moves the anchor to `index`.
    /// - A plain click selects only `index` and sets the anchor to `index`.
    pub fn click(&mut self, index: usize, ctrl: bool, shift: bool) {
        if shift {
            match self.anchor {
                Some(anchor) => {
                    let (start, end) = if anchor <= index {
                        (anchor, index)
                    } else {
                        (index, anchor)
                    };
                    self.selected = (start..=end).collect();
                }
                None => {
                    self.selected.clear();
                    self.selected.insert(index);
                }
            }
        } else if ctrl {
            if !self.selected.remove(&index) {
                self.selected.insert(index);
            }
            self.anchor = Some(index);
        } else {
            self.selected.clear();
            self.selected.insert(index);
            self.anchor = Some(index);
        }
    }

    pub fn select_all(&mut self, total: usize) {
        self.selected = (0..total).collect();
    }

    pub fn clear(&mut self) {
        self.selected.clear();
        self.anchor = None;
    }

    /// Selected indices in ascending order, ignoring out-of-range entries, or
    /// every index in `0..total` when nothing valid is selected.
    pub fn selected_or_all(&self, total: usize) -> Vec<usize> {
        let filtered: Vec<usize> = self
            .selected
            .iter()
            .copied()
            .filter(|&index| index < total)
            .collect();
        if filtered.is_empty() {
            (0..total).collect()
        } else {
            filtered
        }
    }

    /// After deleting pages the old indices no longer describe the session:
    /// drop both the selection and the anchor.
    pub fn after_delete(&mut self, total_after: usize) {
        let _ = total_after;
        self.clear();
    }

    /// Shift selection indices and the anchor like a single-page move
    /// `from -> to` (`PageSet::move_page` semantics): the moved page lands at
    /// `to`, pages in between shift by one.
    pub fn after_move(&mut self, from: usize, to: usize) {
        if from == to {
            return;
        }
        self.selected = self
            .selected
            .iter()
            .map(|&index| moved_index(from, to, index))
            .collect();
        self.anchor = self.anchor.map(|anchor| moved_index(from, to, anchor));
    }
}
