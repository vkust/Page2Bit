use page2bit_viewer::selection::{moved_index, PageSelection};

fn indices(selection: &PageSelection) -> Vec<usize> {
    selection.selected().iter().copied().collect()
}

#[test]
fn plain_click_selects_only_index_and_sets_anchor() {
    let mut selection = PageSelection::new();
    selection.click(1, false, false);
    selection.click(3, false, false);
    assert_eq!(indices(&selection), vec![3]);
    // The plain click on 3 moved the anchor, so Shift-click on 1 selects 1..=3.
    selection.click(1, false, true);
    assert_eq!(indices(&selection), vec![1, 2, 3]);
}

#[test]
fn ctrl_click_toggles_on_and_off_and_keeps_multiple() {
    let mut selection = PageSelection::new();
    selection.click(1, false, false);
    selection.click(3, true, false);
    assert_eq!(indices(&selection), vec![1, 3]);
    selection.click(1, true, false);
    assert_eq!(indices(&selection), vec![3]);
    selection.click(5, true, false);
    selection.click(5, true, false);
    assert_eq!(indices(&selection), vec![3]);
    // Ctrl-click moves the anchor even when it toggles a page off.
    selection.click(1, false, true);
    assert_eq!(indices(&selection), vec![1, 2, 3, 4, 5]);
}

#[test]
fn shift_click_selects_inclusive_range_from_anchor_and_keeps_anchor() {
    let mut selection = PageSelection::new();
    selection.click(1, false, false);
    selection.click(4, false, true);
    assert_eq!(indices(&selection), vec![1, 2, 3, 4]);
    // Anchor is still 1.
    selection.click(2, false, true);
    assert_eq!(indices(&selection), vec![1, 2]);
    selection.click(0, false, true);
    assert_eq!(indices(&selection), vec![0, 1]);
}

#[test]
fn shift_click_without_anchor_selects_only_index_and_keeps_no_anchor() {
    let mut selection = PageSelection::new();
    selection.click(3, false, true);
    assert_eq!(indices(&selection), vec![3]);
    // No anchor was established, so the second Shift-click also selects one page.
    selection.click(1, false, true);
    assert_eq!(indices(&selection), vec![1]);
    // A plain click establishes the anchor again.
    selection.click(2, false, false);
    selection.click(4, false, true);
    assert_eq!(indices(&selection), vec![2, 3, 4]);
}

#[test]
fn shift_takes_precedence_over_ctrl() {
    let mut selection = PageSelection::new();
    selection.click(1, false, false);
    selection.click(3, true, true);
    assert_eq!(indices(&selection), vec![1, 2, 3]);
    // Anchor is unchanged (1).
    selection.click(0, false, true);
    assert_eq!(indices(&selection), vec![0, 1]);
}

#[test]
fn select_all_selects_all_pages_up_to_total() {
    let mut selection = PageSelection::new();
    selection.select_all(4);
    assert_eq!(indices(&selection), vec![0, 1, 2, 3]);
    selection.select_all(2);
    assert_eq!(indices(&selection), vec![0, 1]);
    selection.select_all(0);
    assert!(selection.selected().is_empty());
}

#[test]
fn selected_or_all_returns_selection_or_all_and_filters_invalid_indices() {
    let mut selection = PageSelection::new();
    assert_eq!(selection.selected_or_all(4), vec![0, 1, 2, 3]);
    assert_eq!(selection.selected_or_all(0), Vec::<usize>::new());

    selection.click(0, false, false);
    selection.click(2, true, false);
    assert_eq!(selection.selected_or_all(4), vec![0, 2]);
    // Index 2 is out of range for total 2 and is ignored; selection is not empty.
    assert_eq!(selection.selected_or_all(2), vec![0]);
    assert_eq!(selection.selected_or_all(1), vec![0]);
    assert_eq!(selection.selected_or_all(0), Vec::<usize>::new());

    // Only out-of-range indices selected: treated as no selection.
    selection.clear();
    selection.click(10, false, false);
    assert_eq!(indices(&selection), vec![10]);
    assert_eq!(selection.selected_or_all(2), vec![0, 1]);
}

#[test]
fn clear_removes_selection_and_anchor() {
    let mut selection = PageSelection::new();
    selection.click(2, false, false);
    selection.click(3, true, false);
    assert_eq!(indices(&selection), vec![2, 3]);
    selection.clear();
    assert!(selection.selected().is_empty());
    selection.click(1, false, true);
    assert_eq!(indices(&selection), vec![1]);
}

#[test]
fn after_delete_clears_selection_and_anchor() {
    let mut selection = PageSelection::new();
    selection.click(1, false, false);
    selection.click(3, false, true);
    assert_eq!(indices(&selection), vec![1, 2, 3]);
    selection.after_delete(2);
    assert!(selection.selected().is_empty());
    assert_eq!(selection.selected_or_all(2), vec![0, 1]);
    selection.click(0, false, true);
    assert_eq!(indices(&selection), vec![0]);

    selection.after_delete(0);
    assert!(selection.selected().is_empty());
    assert_eq!(selection.selected_or_all(0), Vec::<usize>::new());
}

#[test]
fn after_move_shifts_selection_and_anchor_like_the_moved_page() {
    // Moving the anchor page forwards: {1,2,3}, anchor 1 -> {1,2,3}, anchor 3.
    let mut selection = PageSelection::new();
    selection.click(1, false, false);
    selection.click(3, false, true);
    assert_eq!(indices(&selection), vec![1, 2, 3]);
    selection.after_move(1, 3);
    assert_eq!(indices(&selection), vec![1, 2, 3]);
    selection.click(2, false, true);
    assert_eq!(indices(&selection), vec![2, 3]);

    // Moving a selected page forwards out of a non-contiguous set:
    // {1,2}, anchor 2; 1 -> 3 gives {1,3}, anchor 1.
    let mut selection = PageSelection::new();
    selection.click(1, false, false);
    selection.click(2, true, false);
    assert_eq!(indices(&selection), vec![1, 2]);
    selection.after_move(1, 3);
    assert_eq!(indices(&selection), vec![1, 3]);
    selection.click(3, false, true);
    assert_eq!(indices(&selection), vec![1, 2, 3]);

    // Moving a selected page backwards: {1,3}, anchor 3; 3 -> 1 gives {1,2}, anchor 1.
    let mut selection = PageSelection::new();
    selection.click(1, false, false);
    selection.click(3, true, false);
    assert_eq!(indices(&selection), vec![1, 3]);
    selection.after_move(3, 1);
    assert_eq!(indices(&selection), vec![1, 2]);
    selection.click(3, false, true);
    assert_eq!(indices(&selection), vec![1, 2, 3]);

    // Moving a page that is not selected shifts selected pages and anchor in between:
    // {0,2}, anchor 2; 1 -> 2 gives {0,1}, anchor 1.
    let mut selection = PageSelection::new();
    selection.click(0, false, false);
    selection.click(2, true, false);
    assert_eq!(indices(&selection), vec![0, 2]);
    selection.after_move(1, 2);
    assert_eq!(indices(&selection), vec![0, 1]);
    selection.click(1, false, true);
    assert_eq!(indices(&selection), vec![1]);
}

#[test]
fn after_move_is_a_no_op_for_same_or_extreme_indices() {
    let mut selection = PageSelection::new();
    selection.click(1, false, false);
    selection.click(3, true, false);
    selection.after_move(2, 2);
    assert_eq!(indices(&selection), vec![1, 3]);
    selection.click(4, false, true);
    assert_eq!(indices(&selection), vec![3, 4]);

    // Out-of-range/extreme values must not panic or corrupt a selection of valid pages.
    let mut selection = PageSelection::new();
    selection.click(1, false, false);
    selection.after_move(usize::MAX, 2);
    assert_eq!(indices(&selection), vec![1]);
    selection.after_move(2, usize::MAX);
    assert_eq!(indices(&selection), vec![1]);
    selection.click(1, false, true);
    assert_eq!(indices(&selection), vec![1]);
}

#[test]
fn moved_index_maps_indices_for_single_page_moves() {
    // Moving page 1 -> 3 in a 5-page document: [0,1,2,3,4] -> [0,2,3,1,4],
    // so old index -> new index is 0->0, 1->3, 2->1, 3->2, 4->4.
    let forward = [0usize, 3, 1, 2, 4];
    for (old, expected) in forward.into_iter().enumerate() {
        assert_eq!(moved_index(1, 3, old), expected, "forward old={old}");
    }
    // Moving page 3 -> 1: [0,1,2,3,4] -> [0,3,1,2,4],
    // so old index -> new index is 0->0, 1->2, 2->3, 3->1, 4->4.
    let backward = [0usize, 2, 3, 1, 4];
    for (old, expected) in backward.into_iter().enumerate() {
        assert_eq!(moved_index(3, 1, old), expected, "backward old={old}");
    }
    // from == to is the identity.
    for index in 0..5 {
        assert_eq!(moved_index(2, 2, index), index);
    }
    // Extreme/unusual indices never panic or overflow.
    assert_eq!(moved_index(usize::MAX, 0, 0), 1);
    assert_eq!(moved_index(0, usize::MAX, 0), usize::MAX);
    assert_eq!(moved_index(0, usize::MAX, 5), 4);
}
