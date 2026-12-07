//! Which instance-buffer slot each viewport row draws from.
//!
//! A pane's instance buffer is a ring of one slot per viewport row. A row's
//! slot holds the records of one content id, and the row map says which slot
//! each viewport row draws. When rows move (scrolling), the content stays in
//! its slot and only the row map changes; a slot is rewritten only when a row
//! has content no slot holds.
//!
//! This is a pure function of what the GPU holds and what the CPU has, so it
//! gives the right answer however many frames were skipped in between.

use std::collections::HashMap;

/// Content id of a slot that holds nothing usable, or of a row that has no id
/// to compare. It never matches anything.
pub const NO_ID: u64 = 0;

/// What [`plan_row_slots`] decided for one prepare.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SlotPlan {
    /// The slot each viewport row draws.
    pub map: Vec<u32>,
    /// `(row, slot)` pairs whose slot must be rewritten with that row's
    /// records, in row order.
    pub uploads: Vec<(usize, u32)>,
}

/// Assign every viewport row a slot, reusing the slots whose content id the
/// row has, and update `held` (the content id of each slot) to match the
/// uploads in the plan.
///
/// `ids[row]` is the content id of the row; [`NO_ID`] never matches, so such a
/// row is always uploaded. `held` and `ids` have one entry per viewport row.
///
/// A row keeps its own slot when that holds its id. A row whose id some other
/// slot holds takes that slot (the content moved). When several rows have the
/// same id (blank rows, say) and fewer slots hold it, the first rows take
/// those slots and the others are uploaded into free slots, because the
/// records of equal content are built for their own row. A slot nobody claims
/// is free: rows with no slot take the lowest free slots in row order.
pub fn plan_row_slots(held: &mut [u64], ids: &[u64]) -> SlotPlan {
    debug_assert_eq!(held.len(), ids.len());
    const UNASSIGNED: u32 = u32::MAX;
    let count = ids.len();
    let mut map = vec![UNASSIGNED; count];
    let mut claimed = vec![false; count];

    // A row stays in its slot when the slot still holds its content.
    let mut unmatched = false;
    for row in 0..count {
        if ids[row] != NO_ID && held[row] == ids[row] {
            map[row] = row as u32;
            claimed[row] = true;
        } else {
            unmatched = true;
        }
    }

    // A row whose content sits in another slot takes that slot.
    if unmatched {
        let mut holders: HashMap<u64, Vec<u32>> = HashMap::new();
        for slot in (0..count).rev() {
            if !claimed[slot] && held[slot] != NO_ID {
                holders.entry(held[slot]).or_default().push(slot as u32);
            }
        }
        for row in 0..count {
            if map[row] != UNASSIGNED || ids[row] == NO_ID {
                continue;
            }
            if let Some(slot) = holders.get_mut(&ids[row]).and_then(Vec::pop) {
                map[row] = slot;
                claimed[slot as usize] = true;
            }
        }
    }

    // The rest take free slots and are uploaded.
    let mut uploads = Vec::new();
    let mut free = (0..count).filter(|&slot| !claimed[slot]);
    for row in 0..count {
        if map[row] != UNASSIGNED {
            continue;
        }
        let slot = free
            .next()
            .expect("as many slots as rows, so one is free for each row left");
        map[row] = slot as u32;
        held[slot] = ids[row];
        uploads.push((row, slot as u32));
    }
    SlotPlan { map, uploads }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plan(held: &[u64], ids: &[u64]) -> (SlotPlan, Vec<u64>) {
        let mut held = held.to_vec();
        let plan = plan_row_slots(&mut held, ids);
        (plan, held)
    }

    #[test]
    fn a_new_pane_uploads_every_row_into_its_own_slot() {
        let (plan, held) = plan(&[0; 4], &[1, 2, 3, 4]);
        assert_eq!(plan.map, [0, 1, 2, 3]);
        assert_eq!(plan.uploads, [(0, 0), (1, 1), (2, 2), (3, 3)]);
        assert_eq!(held, [1, 2, 3, 4]);
    }

    #[test]
    fn unchanged_rows_upload_nothing() {
        let (plan, held) = plan(&[1, 2, 3, 4], &[1, 2, 3, 4]);
        assert_eq!(plan.map, [0, 1, 2, 3]);
        assert!(plan.uploads.is_empty());
        assert_eq!(held, [1, 2, 3, 4]);
    }

    #[test]
    fn one_changed_row_uploads_into_its_own_slot() {
        let (plan, held) = plan(&[1, 2, 3, 4], &[1, 9, 3, 4]);
        assert_eq!(plan.map, [0, 1, 2, 3]);
        assert_eq!(plan.uploads, [(1, 1)]);
        assert_eq!(held, [1, 9, 3, 4]);
    }

    #[test]
    fn scrolling_moves_rows_between_slots_and_uploads_only_the_new_row() {
        // Every row moves up one line and a new one appears at the bottom.
        let (plan, held) = plan(&[1, 2, 3, 4], &[2, 3, 4, 5]);
        assert_eq!(plan.map, [1, 2, 3, 0]);
        // The only slot nobody claims is the one that held the row that left.
        assert_eq!(plan.uploads, [(3, 0)]);
        assert_eq!(held, [5, 2, 3, 4]);

        // The next scroll moves them again.
        let (plan, _) = self::plan(&held, &[3, 4, 5, 6]);
        assert_eq!(plan.map, [2, 3, 0, 1]);
        assert_eq!(plan.uploads, [(3, 1)]);
    }

    #[test]
    fn scrolling_down_moves_rows_the_other_way() {
        let (plan, _) = plan(&[2, 3, 4, 5], &[1, 2, 3, 4]);
        assert_eq!(plan.map, [3, 0, 1, 2]);
        assert_eq!(plan.uploads, [(0, 3)]);
    }

    #[test]
    fn the_map_is_a_permutation_of_the_slots() {
        let cases: [(&[u64], &[u64]); 4] = [
            (&[1, 2, 3, 4, 5], &[3, 3, 3, 1, 9]),
            (&[7, 7, 7, 7, 7], &[7, 7, 8, 8, 7]),
            (&[1, 2, 3, 4, 5], &[0, 0, 0, 0, 0]),
            (&[0, 0, 0, 0, 0], &[5, 4, 3, 2, 1]),
        ];
        for (held, ids) in cases {
            let (plan, held) = plan(held, ids);
            let mut slots = plan.map.clone();
            slots.sort_unstable();
            assert_eq!(slots, [0, 1, 2, 3, 4], "{ids:?}");
            // After the plan every row's slot holds its id, or the row has none.
            for (row, &slot) in plan.map.iter().enumerate() {
                assert!(ids[row] == NO_ID || held[slot as usize] == ids[row]);
            }
        }
    }

    #[test]
    fn a_duplicate_takes_a_free_slot_instead_of_the_slot_of_the_row_that_stays() {
        // Rows 0 and 2 are blank (id 7); only slot 0 holds that content, and
        // row 0 stays in it, so row 2 uploads.
        let (plan, held) = plan(&[7, 2, 3, 4], &[7, 2, 7, 4]);
        assert_eq!(plan.map, [0, 1, 2, 3]);
        assert_eq!(plan.uploads, [(2, 2)]);
        assert_eq!(held, [7, 2, 7, 4]);
    }

    #[test]
    fn a_moved_duplicate_takes_a_free_slot_that_holds_its_id() {
        // The two blank rows move down one; two slots hold the blank content.
        let (plan, held) = plan(&[7, 7, 3, 4], &[1, 7, 7, 3]);
        // Row 1 stays in slot 1; row 2 takes slot 0 (blank); row 3 takes slot
        // 2 (id 3); the new row takes the slot nobody claims.
        assert_eq!(plan.map, [3, 1, 0, 2]);
        assert_eq!(plan.uploads, [(0, 3)]);
        assert_eq!(held, [7, 7, 3, 1]);
    }

    #[test]
    fn a_row_without_an_id_is_always_uploaded() {
        let (plan, held) = plan(&[0, 0], &[0, 0]);
        assert_eq!(plan.uploads, [(0, 0), (1, 1)]);
        // It leaves its slot holding nothing a later row could match.
        assert_eq!(held, [0, 0]);
        let (plan, _) = self::plan(&held, &[0, 0]);
        assert_eq!(plan.uploads, [(0, 0), (1, 1)]);
    }

    #[test]
    fn skipped_prepares_upload_everything_changed_since_the_last_one() {
        // The CPU changed row 1 in frame N and row 2 in frame N+1; only frame
        // N+1 is prepared. Both are uploaded because the plan compares with
        // what the GPU holds, not with the previous CPU state.
        let (plan, held) = plan(&[1, 2, 3, 4], &[1, 8, 9, 4]);
        assert_eq!(plan.uploads, [(1, 1), (2, 2)]);
        assert_eq!(held, [1, 8, 9, 4]);
    }
}
