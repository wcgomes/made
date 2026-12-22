//! Pure slot model of the workspace tab strip.
//!
//! A slot is one tab: a plain workspace or a group of workspaces that presents
//! its focused member. The model knows nothing about egui or workbenches, so
//! the strip, `close_workspace` and the tests agree on order, groups and focus.
//! Order and groups live only in memory: a new run opens every workspace
//! ungrouped, in opening order.

use crate::app::WorkspaceId;

/// Identity of a group, allocated when the group is created and never reused.
/// It survives a focus swap, the removal of any member and being a merge
/// target; a merged-away group's id disappears.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct GroupId(u64);

impl GroupId {
    /// Numeric identity for widget ids and tests.
    pub const fn get(self) -> u64 {
        self.0
    }
}

/// One item of a tab slot: a workspace's terminal/TUI surface, or the file
/// or git diff open in that workspace. A file member is backed by the same
/// workspace (its root, explorer and processes); the member only chooses
/// which surface the slot presents and selects.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TabMember {
    /// The workspace's live terminal/TUI surface.
    Workspace(WorkspaceId),
    /// The workspace's open file or diff surface.
    File(WorkspaceId),
}

impl TabMember {
    /// The workspace backing this member.
    pub const fn workspace(self) -> WorkspaceId {
        match self {
            Self::Workspace(id) | Self::File(id) => id,
        }
    }

    /// Whether this member presents the workspace's file/diff surface.
    pub const fn is_file(self) -> bool {
        matches!(self, Self::File(_))
    }
}

impl From<WorkspaceId> for TabMember {
    fn from(id: WorkspaceId) -> Self {
        Self::Workspace(id)
    }
}

/// One tab of the strip.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Slot {
    /// A plain tab presenting one member.
    Single(TabMember),
    /// A group of at least two members, shown as its focused member.
    Group {
        id: GroupId,
        /// Stable member order.
        members: Vec<TabMember>,
        /// The member the tab presents; the selected member when this group
        /// is the selected tab.
        focused: TabMember,
    },
}

/// What identifies a slot across frames: a plain tab keeps its member, a
/// group keeps its group id.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SlotKey {
    Single(TabMember),
    Group(GroupId),
}

impl Slot {
    /// The slot's identity.
    pub fn key(&self) -> SlotKey {
        match self {
            Self::Single(member) => SlotKey::Single(*member),
            Self::Group { id, .. } => SlotKey::Group(*id),
        }
    }

    /// Every member of the slot, in member order.
    pub fn members(&self) -> &[TabMember] {
        match self {
            Self::Single(member) => std::slice::from_ref(member),
            Self::Group { members, .. } => members,
        }
    }

    /// The member the slot presents.
    pub fn focused(&self) -> TabMember {
        match self {
            Self::Single(member) => *member,
            Self::Group { focused, .. } => *focused,
        }
    }

    /// The workspace the slot presents and selects.
    pub fn focused_workspace(&self) -> WorkspaceId {
        self.focused().workspace()
    }

    /// Whether `member` belongs to this slot.
    pub fn contains(&self, member: TabMember) -> bool {
        self.members().contains(&member)
    }

    /// Whether any member of this slot is backed by `id`.
    pub fn contains_workspace(&self, id: WorkspaceId) -> bool {
        self.members().iter().any(|member| member.workspace() == id)
    }
}

/// What closing a workspace asks of the selection.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CloseOutcome {
    /// The member to select when the closed one was selected: the
    /// following slot's, else the preceding slot's, a group's focused member;
    /// `None` when the strip is empty.
    pub selected_after: Option<TabMember>,
}

/// The ordered slots of the open workspaces.
#[derive(Debug, Default)]
pub struct TabStrip {
    slots: Vec<Slot>,
    groups_allocated: u64,
}

impl TabStrip {
    /// The slots in strip order.
    pub fn slots(&self) -> &[Slot] {
        &self.slots
    }

    /// Every member in strip order, group members consecutively. A workspace
    /// with an extracted file appears twice: once per surface.
    pub fn order(&self) -> impl Iterator<Item = TabMember> + '_ {
        self.slots
            .iter()
            .flat_map(|slot| slot.members().iter().copied())
    }

    /// Index of the slot with this key.
    pub fn index_of(&self, key: SlotKey) -> Option<usize> {
        self.slots.iter().position(|slot| slot.key() == key)
    }

    /// Index of the slot that contains `member`.
    pub fn slot_of(&self, member: TabMember) -> Option<usize> {
        self.slots.iter().position(|slot| slot.contains(member))
    }

    /// Index of the slot that contains the workspace's terminal member.
    pub fn slot_of_workspace(&self, id: WorkspaceId) -> Option<usize> {
        self.slot_of(TabMember::Workspace(id))
    }

    /// Whether the strip holds `member`.
    pub fn contains(&self, member: TabMember) -> bool {
        self.slot_of(member).is_some()
    }

    /// A new workspace opens ungrouped at the end of the strip.
    pub fn open(&mut self, id: WorkspaceId) {
        self.slots.push(Slot::Single(TabMember::Workspace(id)));
    }

    /// Add the workspace's file member to the workspace's own slot and focus
    /// it there, the way opening a file presents it in that workspace's tab.
    /// The file member lands immediately before the workspace member, so the
    /// terminal icon is the first companion icon. Returns whether the strip
    /// changed; a file member that already exists anywhere is left where it
    /// is (it may have been dragged out or into another tab).
    pub fn ensure_file_member(&mut self, id: WorkspaceId) -> bool {
        let file = TabMember::File(id);
        if self.contains(file) {
            return false;
        }
        let workspace = TabMember::Workspace(id);
        let Some(index) = self.slot_of(workspace) else {
            return false;
        };
        match &mut self.slots[index] {
            Slot::Single(member) if *member == workspace => {
                let group = self.allocate_group();
                self.slots[index] = Slot::Group {
                    id: group,
                    members: vec![file, workspace],
                    focused: file,
                };
            }
            Slot::Group {
                members, focused, ..
            } => {
                // The file lands first and its workspace second, so the
                // companion terminal icon sits immediately after the
                // hairline, ahead of the other grouped members.
                if let Some(at) = members.iter().position(|m| *m == workspace) {
                    members.remove(at);
                    members.insert(0, file);
                    members.insert(1, workspace);
                }
                *focused = file;
            }
            _ => return false,
        }
        true
    }

    /// Take the workspace's file member out of the strip: its slot dissolves
    /// or shrinks like any member removal, and a focused file hands focus to
    /// the next member. Returns whether the strip changed.
    pub fn remove_file_member(&mut self, id: WorkspaceId) -> bool {
        let file = TabMember::File(id);
        let Some(index) = self.slot_of(file) else {
            return false;
        };
        if self.is_group(index) {
            self.detach(index, file);
        } else {
            self.slots.remove(index);
        }
        true
    }

    /// Move `slot` so it sits immediately before the slot that is at `before`
    /// now (`slots().len()` means the end). Returns whether the order changed.
    pub fn reorder(&mut self, slot: usize, before: usize) -> bool {
        if slot >= self.slots.len() || before > self.slots.len() {
            return false;
        }
        if before == slot || before == slot + 1 {
            return false;
        }
        let moved = self.slots.remove(slot);
        let at = if before > slot { before - 1 } else { before };
        self.slots.insert(at, moved);
        true
    }

    /// Exchange the positions of two slots. Returns whether the order changed.
    pub fn swap(&mut self, a: usize, b: usize) -> bool {
        if a == b || a >= self.slots.len() || b >= self.slots.len() {
            return false;
        }
        self.slots.swap(a, b);
        true
    }

    /// Merge `source` into `target`: the target's members first, then the
    /// source's, at the target's position. The result keeps the target's group
    /// id (a plain target gets a new one) and focuses `selected` when it is a
    /// member, else the target's focused member.
    pub fn group(&mut self, source: usize, target: usize, selected: Option<TabMember>) -> bool {
        if source == target || source >= self.slots.len() || target >= self.slots.len() {
            return false;
        }
        let incoming = self.slots[source].members().to_vec();
        self.merge_into(target, incoming, selected);
        self.slots.remove(source);
        true
    }

    /// Move one member of a group into the group or plain tab at `target`,
    /// after that target's members. A group left with one member dissolves in
    /// place, so slot indices do not shift.
    pub fn join(&mut self, member: TabMember, target: usize, selected: Option<TabMember>) -> bool {
        let Some(from) = self.slot_of(member) else {
            return false;
        };
        if target >= self.slots.len() || from == target || !self.is_group(from) {
            return false;
        }
        self.detach(from, member);
        self.merge_into(target, vec![member], selected);
        true
    }

    /// Make one member of a group a plain tab immediately before the slot that
    /// is at `before` now (`slots().len()` means the end).
    pub fn extract(&mut self, member: TabMember, before: usize) -> bool {
        let Some(from) = self.slot_of(member) else {
            return false;
        };
        if before > self.slots.len() || !self.is_group(from) {
            return false;
        }
        self.detach(from, member);
        self.slots.insert(before, Slot::Single(member));
        true
    }

    /// Make a member a plain tab immediately after its group.
    pub fn remove_from_group(&mut self, member: TabMember) -> bool {
        match self.slot_of(member) {
            Some(from) => self.extract(member, from + 1),
            None => false,
        }
    }

    /// Turn every member of a group into a plain tab, in member order, at the
    /// group's position.
    pub fn ungroup(&mut self, slot: usize) -> bool {
        let Some(Slot::Group { members, .. }) = self.slots.get(slot) else {
            return false;
        };
        let singles: Vec<Slot> = members.iter().map(|id| Slot::Single(*id)).collect();
        self.slots.splice(slot..=slot, singles);
        true
    }

    /// Make `member` its group's focused member. The previously focused
    /// member takes the position `member` had in member order, so the group's
    /// icons show the old focus where the clicked one was. Returns whether
    /// the focus moved.
    pub fn focus(&mut self, member: TabMember) -> bool {
        for slot in &mut self.slots {
            if let Slot::Group {
                members, focused, ..
            } = slot
            {
                let Some(to) = members.iter().position(|m| *m == member) else {
                    continue;
                };
                if *focused == member {
                    return false;
                }
                if let Some(from) = members.iter().position(|m| m == focused) {
                    members.swap(from, to);
                }
                *focused = member;
                return true;
            }
        }
        false
    }

    /// Remove a closed workspace, both its members where they are. A group's
    /// focused member hands focus to the next member in member order,
    /// wrapping; a group left with one member becomes that member's plain
    /// tab at the same position.
    pub fn close(&mut self, id: WorkspaceId) -> CloseOutcome {
        self.remove_file_member(id);
        let workspace = TabMember::Workspace(id);
        let Some(index) = self.slot_of(workspace) else {
            return CloseOutcome {
                selected_after: None,
            };
        };
        if self.is_group(index) {
            self.detach(index, workspace);
            return CloseOutcome {
                selected_after: Some(self.slots[index].focused()),
            };
        }
        self.slots.remove(index);
        let selected_after = self
            .slots
            .get(index)
            .or_else(|| {
                index
                    .checked_sub(1)
                    .and_then(|before| self.slots.get(before))
            })
            .map(Slot::focused);
        CloseOutcome { selected_after }
    }

    fn is_group(&self, index: usize) -> bool {
        matches!(self.slots.get(index), Some(Slot::Group { .. }))
    }

    fn allocate_group(&mut self) -> GroupId {
        self.groups_allocated += 1;
        GroupId(self.groups_allocated)
    }

    /// Append `incoming` to the slot at `target`, turning a plain tab into a
    /// group.
    fn merge_into(&mut self, target: usize, incoming: Vec<TabMember>, selected: Option<TabMember>) {
        let id = match &self.slots[target] {
            Slot::Group { id, .. } => *id,
            Slot::Single(_) => self.allocate_group(),
        };
        let target_focused = self.slots[target].focused();
        let mut members = self.slots[target].members().to_vec();
        members.extend(incoming);
        let focused = selected
            .filter(|selected| members.contains(selected))
            .unwrap_or(target_focused);
        self.slots[target] = Slot::Group {
            id,
            members,
            focused,
        };
    }

    /// Take a member out of the group at `index`, in place. A removed focused
    /// member hands focus to the next member, wrapping; a group left with one
    /// member dissolves into its plain tab.
    fn detach(&mut self, index: usize, member: TabMember) {
        let Slot::Group {
            members, focused, ..
        } = &mut self.slots[index]
        else {
            return;
        };
        let Some(position) = members.iter().position(|id| *id == member) else {
            return;
        };
        members.remove(position);
        if *focused == member {
            *focused = members[position % members.len()];
        }
        if members.len() == 1 {
            self.slots[index] = Slot::Single(members[0]);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ws(n: u64) -> WorkspaceId {
        WorkspaceId(n)
    }

    fn wmember(n: u64) -> TabMember {
        TabMember::Workspace(ws(n))
    }

    /// A strip of workspaces 1..=count in opening order.
    fn fixture(count: u64) -> TabStrip {
        let mut strip = TabStrip::default();
        for n in 1..=count {
            strip.open(ws(n));
        }
        strip
    }

    fn singles(ids: &[u64]) -> Vec<Slot> {
        ids.iter().map(|n| Slot::Single(wmember(*n))).collect()
    }

    fn members(ids: &[u64]) -> Vec<TabMember> {
        ids.iter().map(|n| wmember(*n)).collect()
    }

    fn group_of(strip: &TabStrip, index: usize) -> (GroupId, Vec<TabMember>, TabMember) {
        match &strip.slots()[index] {
            Slot::Group {
                id,
                members,
                focused,
            } => (*id, members.clone(), *focused),
            other => panic!("slot {index} is not a group: {other:?}"),
        }
    }

    /// The model's invariants: every workspace once, groups of two or more
    /// with a focused member among them, and the selected workspace focused
    /// in its group.
    fn assert_invariants(strip: &TabStrip, expected: &[u64], selected: Option<u64>) {
        let mut order: Vec<u64> = strip.order().map(|m| m.workspace().get()).collect();
        order.sort_unstable();
        let mut expected = expected.to_vec();
        expected.sort_unstable();
        assert_eq!(order, expected, "every workspace appears exactly once");
        for slot in strip.slots() {
            if let Slot::Group {
                members, focused, ..
            } = slot
            {
                assert!(members.len() >= 2, "a group holds two or more: {slot:?}");
                assert!(members.contains(focused), "focused is a member: {slot:?}");
            }
        }
        if let Some(selected) = selected {
            let slot = &strip.slots()[strip.slot_of_workspace(ws(selected)).unwrap()];
            assert_eq!(
                slot.focused(),
                wmember(selected),
                "selected is focused: {slot:?}"
            );
        }
    }

    #[test]
    fn tab_strip_starts_empty_and_opens_in_opening_order() {
        let mut strip = TabStrip::default();
        assert!(strip.slots().is_empty());
        assert_eq!(strip.order().count(), 0);
        strip.open(ws(3));
        strip.open(ws(1));
        strip.open(ws(2));
        assert_eq!(strip.slots(), singles(&[3, 1, 2]));
        assert_eq!(strip.slot_of(wmember(1)), Some(1));
        assert_eq!(strip.index_of(SlotKey::Single(wmember(2))), Some(2));
    }

    #[test]
    fn tab_strip_new_workspace_opens_ungrouped_at_the_end() {
        let mut strip = fixture(3);
        assert!(strip.group(0, 1, None));
        strip.open(ws(4));
        assert_eq!(strip.slots().len(), 3);
        assert_eq!(strip.slots()[2], Slot::Single(wmember(4)));
        assert_invariants(&strip, &[1, 2, 3, 4], None);
    }

    #[test]
    fn tab_strip_reorder_moves_before_and_after_and_ignores_itself() {
        let mut strip = fixture(4);
        // A dragged onto the right of C: order B, C, A, D.
        assert!(strip.reorder(0, 3));
        assert_eq!(strip.slots(), singles(&[2, 3, 1, 4]));
        // Leftward: D before B.
        assert!(strip.reorder(3, 0));
        assert_eq!(strip.slots(), singles(&[4, 2, 3, 1]));
        // To the very end.
        assert!(strip.reorder(0, 4));
        assert_eq!(strip.slots(), singles(&[2, 3, 1, 4]));
        // Onto itself, on either side: no change.
        assert!(!strip.reorder(1, 1));
        assert!(!strip.reorder(1, 2));
        assert!(!strip.reorder(9, 0));
        assert!(!strip.reorder(0, 9));
        assert_eq!(strip.slots(), singles(&[2, 3, 1, 4]));
        assert_invariants(&strip, &[1, 2, 3, 4], None);
    }

    #[test]
    fn tab_strip_swap_exchanges_two_slots_only() {
        let mut strip = fixture(4);
        assert!(strip.swap(1, 3));
        assert_eq!(strip.slots(), singles(&[1, 4, 3, 2]));
        assert!(!strip.swap(2, 2));
        assert!(!strip.swap(0, 4));
        assert_eq!(strip.slots(), singles(&[1, 4, 3, 2]));
    }

    #[test]
    fn tab_strip_group_puts_target_members_first() {
        let mut strip = fixture(3);
        // C dropped on the center of B.
        assert!(strip.group(2, 1, Some(wmember(1))));
        assert_eq!(strip.slots().len(), 2);
        let (_, grouped, focused) = group_of(&strip, 1);
        assert_eq!(grouped, members(&[2, 3]));
        // The selected workspace is not a member: the target's focused member.
        assert_eq!(focused, wmember(2));
        assert_eq!(strip.slots()[0], Slot::Single(wmember(1)));
        assert!(!strip.group(0, 0, None));
        assert!(!strip.group(0, 5, None));
        assert_invariants(&strip, &[1, 2, 3], Some(1));
    }

    #[test]
    fn tab_strip_group_focus_prefers_the_selected_member() {
        let mut strip = fixture(3);
        assert!(strip.group(2, 1, Some(wmember(3))));
        assert_eq!(group_of(&strip, 1).2, wmember(3));

        let mut strip = fixture(3);
        assert!(strip.group(0, 1, Some(wmember(1))));
        assert_eq!(group_of(&strip, 0).1, members(&[2, 1]));
        assert_eq!(group_of(&strip, 0).2, wmember(1));
    }

    #[test]
    fn tab_strip_merging_groups_keeps_the_target_id_and_drops_the_source_id() {
        let mut strip = fixture(5);
        assert!(strip.group(1, 0, None));
        let first = group_of(&strip, 0).0;
        assert!(strip.group(2, 1, None));
        let second = group_of(&strip, 1).0;
        assert_ne!(first, second);
        // Slots: (1, 2), (3, 4), 5. Drop the first on the second.
        assert!(strip.group(0, 1, Some(wmember(2))));
        let (id, merged, focused) = group_of(&strip, 0);
        assert_eq!(id, second);
        assert_eq!(merged, members(&[3, 4, 1, 2]));
        assert_eq!(focused, wmember(2));
        assert_eq!(strip.index_of(SlotKey::Group(first)), None);
        assert_eq!(strip.slots()[1], Slot::Single(wmember(5)));
        assert_invariants(&strip, &[1, 2, 3, 4, 5], Some(2));
    }

    #[test]
    fn tab_strip_group_ids_are_monotonic_and_never_reused() {
        let mut strip = fixture(4);
        assert!(strip.group(1, 0, None));
        let first = group_of(&strip, 0).0;
        assert!(strip.ungroup(0));
        assert!(strip.group(1, 0, None));
        let second = group_of(&strip, 0).0;
        assert!(second.get() > first.get());
        // A plain tab dropped onto a group joins it and keeps the id.
        assert!(strip.group(2, 0, None));
        assert_eq!(group_of(&strip, 0).0, second);
    }

    #[test]
    fn tab_strip_group_tab_keeps_its_id_across_focus_swap_and_member_changes() {
        let mut strip = fixture(4);
        assert!(strip.group(1, 0, None));
        assert!(strip.group(1, 0, None));
        assert!(strip.group(1, 0, None));
        let id = group_of(&strip, 0).0;
        assert!(strip.focus(wmember(3)));
        assert_eq!(group_of(&strip, 0).0, id);
        assert_eq!(group_of(&strip, 0).2, wmember(3));
        // Removing another member keeps it.
        assert!(strip.remove_from_group(wmember(2)));
        assert_eq!(strip.index_of(SlotKey::Group(id)), Some(0));
        // Closing another member keeps it.
        let _ = strip.close(ws(4));
        assert_eq!(strip.index_of(SlotKey::Group(id)), Some(0));
        assert_eq!(group_of(&strip, 0).1, members(&[3, 1]));
        // A group left with one member is that member's plain tab.
        let _ = strip.close(ws(3));
        assert_eq!(strip.index_of(SlotKey::Group(id)), None);
        assert_eq!(strip.slots()[0], Slot::Single(wmember(1)));
    }

    #[test]
    fn tab_strip_dissolved_group_returns_the_survivor_to_its_workspace_id() {
        let mut strip = fixture(3);
        assert!(strip.group(1, 0, None));
        assert!(matches!(strip.slots()[0].key(), SlotKey::Group(_)));
        assert!(strip.remove_from_group(wmember(2)));
        assert_eq!(strip.slots()[0].key(), SlotKey::Single(wmember(1)));
        assert_eq!(strip.slots()[1].key(), SlotKey::Single(wmember(2)));
        // Plain tabs keep their workspace id as their key.
        assert_eq!(strip.slots()[2].key(), SlotKey::Single(wmember(3)));
    }

    #[test]
    fn tab_strip_extract_places_a_member_before_or_after_a_slot() {
        let mut strip = fixture(4);
        assert!(strip.group(1, 0, None));
        assert!(strip.group(1, 0, None));
        // Slots: (1, 2, 3), 4. Member 2 goes to the end.
        assert!(strip.extract(wmember(2), 2));
        assert_eq!(strip.slots().len(), 3);
        assert_eq!(group_of(&strip, 0).1, members(&[1, 3]));
        assert_eq!(strip.slots()[1], Slot::Single(wmember(4)));
        assert_eq!(strip.slots()[2], Slot::Single(wmember(2)));
        // Member 3 goes before its own group.
        assert!(strip.extract(wmember(3), 0));
        assert_eq!(strip.slots(), singles(&[3, 1, 4, 2]));
        assert!(
            !strip.extract(wmember(3), 0),
            "a plain tab has no group to leave"
        );
        assert!(!strip.extract(wmember(9), 0));
        assert_invariants(&strip, &[1, 2, 3, 4], None);
    }

    #[test]
    fn tab_strip_extracting_the_focused_member_rotates_focus() {
        let mut strip = fixture(3);
        assert!(strip.group(1, 0, None));
        assert!(strip.group(1, 0, None));
        assert!(strip.extract(wmember(1), 1));
        let (_, rest, focused) = group_of(&strip, 0);
        assert_eq!(rest, members(&[2, 3]));
        assert_eq!(focused, wmember(2));
        assert_eq!(strip.slots()[1], Slot::Single(wmember(1)));
    }

    #[test]
    fn tab_strip_join_adds_a_member_to_another_tab_or_group() {
        let mut strip = fixture(4);
        assert!(strip.group(1, 0, None));
        assert!(strip.group(2, 1, None));
        // Slots: (1, 2), (3, 4). Drop member 2 on the center of (3, 4).
        assert!(strip.join(wmember(2), 1, Some(wmember(1))));
        assert_eq!(strip.slots().len(), 2);
        assert_eq!(strip.slots()[0], Slot::Single(wmember(1)));
        let (_, joined, focused) = group_of(&strip, 1);
        assert_eq!(joined, members(&[3, 4, 2]));
        assert_eq!(focused, wmember(3));
        // A member over its own group, a plain tab and a missing target do
        // nothing.
        assert!(!strip.join(wmember(2), 1, None));
        assert!(!strip.join(wmember(1), 1, None));
        assert!(!strip.join(wmember(4), 7, None));
        assert_invariants(&strip, &[1, 2, 3, 4], Some(1));
    }

    #[test]
    fn tab_strip_join_a_plain_target_creates_a_group() {
        let mut strip = fixture(3);
        assert!(strip.group(1, 0, None));
        assert!(strip.join(wmember(2), 1, Some(wmember(2))));
        assert_eq!(strip.slots()[0], Slot::Single(wmember(1)));
        let (_, joined, focused) = group_of(&strip, 1);
        assert_eq!(joined, members(&[3, 2]));
        assert_eq!(focused, wmember(2));
    }

    #[test]
    fn tab_strip_remove_from_group_places_the_member_right_after() {
        let mut strip = fixture(4);
        assert!(strip.group(1, 0, None));
        assert!(strip.group(1, 0, None));
        assert!(strip.remove_from_group(wmember(2)));
        assert_eq!(group_of(&strip, 0).1, members(&[1, 3]));
        assert_eq!(strip.slots()[1], Slot::Single(wmember(2)));
        assert_eq!(strip.slots()[2], Slot::Single(wmember(4)));
        assert!(!strip.remove_from_group(wmember(4)));
    }

    #[test]
    fn tab_strip_ungroup_turns_members_into_plain_tabs_in_order() {
        let mut strip = fixture(4);
        assert!(strip.group(2, 1, None));
        assert!(strip.group(2, 1, None));
        assert_eq!(strip.slots().len(), 2);
        assert!(strip.ungroup(1));
        assert_eq!(strip.slots(), singles(&[1, 2, 3, 4]));
        assert!(!strip.ungroup(1), "a plain tab has nothing to ungroup");
        assert!(!strip.ungroup(9));
    }

    #[test]
    fn tab_strip_focus_swaps_the_two_members_in_member_order() {
        let mut strip = fixture(4);
        assert!(strip.group(1, 0, None));
        assert!(strip.group(1, 0, None));
        assert!(strip.group(1, 0, None));
        let id = group_of(&strip, 0).0;
        assert_eq!(group_of(&strip, 0).1, members(&[1, 2, 3, 4]));
        // Focusing 3 puts the old focus 1 where 3 was.
        assert!(strip.focus(wmember(3)));
        let (kept, order, focused) = group_of(&strip, 0);
        assert_eq!(
            (kept, order, focused),
            (id, members(&[3, 2, 1, 4]), wmember(3))
        );
        // Focusing it again changes nothing; focusing the last swaps again.
        assert!(!strip.focus(wmember(3)));
        assert!(strip.focus(wmember(4)));
        assert_eq!(group_of(&strip, 0).1, members(&[4, 2, 1, 3]));
        // Closing the focused member hands focus to the next in the new order.
        assert_eq!(strip.close(ws(4)).selected_after, Some(wmember(2)));
        assert_eq!(group_of(&strip, 0).1, members(&[2, 1, 3]));
        assert_invariants(&strip, &[1, 2, 3], Some(2));
    }

    #[test]
    fn tab_strip_focus_changes_only_the_group_of_the_member() {
        let mut strip = fixture(3);
        assert!(strip.group(1, 0, None));
        assert!(!strip.focus(wmember(1)), "already focused");
        assert!(strip.focus(wmember(2)));
        assert_eq!(group_of(&strip, 0).2, wmember(2));
        assert!(!strip.focus(wmember(3)), "a plain tab has no focus to move");
        assert!(!strip.focus(wmember(9)));
        assert_invariants(&strip, &[1, 2, 3], Some(2));
    }

    #[test]
    fn tab_strip_one_member_group_dissolves_in_place() {
        let mut strip = fixture(3);
        assert!(strip.group(1, 0, None));
        assert!(strip.extract(wmember(1), 2));
        assert_eq!(strip.slots(), singles(&[2, 3, 1]));
    }

    #[test]
    fn tab_strip_close_plain_selected_selects_following_else_preceding() {
        // Strip B, A, C (A selected): the slot that follows A is C.
        let mut strip = fixture(3);
        assert!(strip.reorder(1, 0));
        assert_eq!(strip.slots(), singles(&[2, 1, 3]));
        assert_eq!(strip.close(ws(1)).selected_after, Some(wmember(3)));
        assert_eq!(strip.slots(), singles(&[2, 3]));
        // The last slot selects the one that precedes it.
        assert_eq!(strip.close(ws(3)).selected_after, Some(wmember(2)));
        // The only slot leaves nothing to select.
        assert_eq!(strip.close(ws(2)).selected_after, None);
        assert!(strip.slots().is_empty());
        // Closing an unknown workspace does nothing.
        assert_eq!(strip.close(ws(7)).selected_after, None);
    }

    #[test]
    fn tab_strip_close_selects_a_following_group_by_its_focused_member() {
        let mut strip = fixture(4);
        assert!(strip.group(3, 2, None));
        assert!(strip.focus(wmember(4)));
        // Slots: 1, 2, (3, 4 focused). Closing 2 selects the group's focus.
        assert_eq!(strip.close(ws(2)).selected_after, Some(wmember(4)));
        // Closing 1, now first, also selects the group.
        assert_eq!(strip.close(ws(1)).selected_after, Some(wmember(4)));
        assert_invariants(&strip, &[3, 4], Some(4));
    }

    #[test]
    fn tab_strip_close_group_hands_focus_to_the_next_member() {
        // Strip B, (A focused and selected, D), C: closing A selects D.
        let mut strip = fixture(4);
        assert!(strip.group(3, 0, None));
        assert!(strip.reorder(0, 2));
        assert_eq!(group_of(&strip, 1).1, members(&[1, 4]));
        let outcome = strip.close(ws(1));
        assert_eq!(outcome.selected_after, Some(wmember(4)));
        assert_eq!(strip.slots(), singles(&[2, 4, 3]));
    }

    #[test]
    fn tab_strip_close_focused_member_rotates_with_wrapping() {
        let mut strip = fixture(3);
        assert!(strip.group(1, 0, None));
        assert!(strip.group(1, 0, None));
        // (1, 2, 3) focused 1: next is 2.
        let outcome = strip.close(ws(1));
        assert_eq!(outcome.selected_after, Some(wmember(2)));
        let (_, rest, focused) = group_of(&strip, 0);
        assert_eq!(rest, members(&[2, 3]));
        assert_eq!(focused, wmember(2));
        // The one member left presents as its plain tab at the same position.
        assert!(strip.focus(wmember(3)));
        assert_eq!(strip.close(ws(3)).selected_after, Some(wmember(2)));
        assert_eq!(strip.slots(), singles(&[2]));
    }

    #[test]
    fn tab_strip_close_last_member_wraps_to_the_first() {
        let mut strip = fixture(4);
        assert!(strip.group(1, 0, None));
        assert!(strip.group(1, 0, None));
        // The selected workspace 4 is the focused member, last in member order.
        assert!(strip.group(1, 0, Some(wmember(4))));
        assert_eq!(group_of(&strip, 0).1, members(&[1, 2, 3, 4]));
        assert_eq!(strip.close(ws(4)).selected_after, Some(wmember(1)));
        assert_eq!(group_of(&strip, 0).2, wmember(1));
    }

    #[test]
    fn tab_strip_close_non_focused_member_changes_only_the_group() {
        let mut strip = fixture(4);
        assert!(strip.group(1, 0, None));
        assert!(strip.group(1, 0, None));
        let id = group_of(&strip, 0).0;
        let outcome = strip.close(ws(2));
        assert_eq!(outcome.selected_after, Some(wmember(1)));
        let (kept, rest, focused) = group_of(&strip, 0);
        assert_eq!((kept, rest, focused), (id, members(&[1, 3]), wmember(1)));
        // The next close leaves one member: its plain tab, others unchanged.
        let outcome = strip.close(ws(3));
        assert_eq!(outcome.selected_after, Some(wmember(1)));
        assert_eq!(strip.slots(), singles(&[1, 4]));
    }

    #[test]
    fn tab_strip_invariants_hold_through_a_mixed_sequence() {
        let mut strip = fixture(6);
        assert!(strip.group(1, 0, Some(wmember(2))));
        assert_invariants(&strip, &[1, 2, 3, 4, 5, 6], Some(2));
        assert!(strip.group(3, 2, None));
        assert!(strip.reorder(2, 0));
        assert_invariants(&strip, &[1, 2, 3, 4, 5, 6], Some(2));
        assert!(strip.join(wmember(4), 1, Some(wmember(2))));
        assert!(strip.extract(wmember(4), 0));
        assert_invariants(&strip, &[1, 2, 3, 4, 5, 6], Some(2));
        let selected = strip
            .close(ws(2))
            .selected_after
            .map(|member| member.workspace().get());
        assert_eq!(selected, Some(1));
        assert_invariants(&strip, &[1, 3, 4, 5, 6], selected);
        let (source, target) = (
            strip.slot_of(wmember(3)).unwrap(),
            strip.slot_of(wmember(1)).unwrap(),
        );
        assert!(strip.group(source, target, Some(wmember(1))));
        assert_invariants(&strip, &[1, 3, 4, 5, 6], selected);
    }

    #[test]
    fn tab_strip_file_member_joins_its_workspace_tab_focused() {
        let mut strip = fixture(2);
        assert!(strip.ensure_file_member(ws(1)));
        assert!(!strip.ensure_file_member(ws(1)), "already present");
        let (_, members, focused) = group_of(&strip, 0);
        assert_eq!(
            members,
            vec![TabMember::File(ws(1)), wmember(1)],
            "the file lands first, the terminal second"
        );
        assert_eq!(focused, TabMember::File(ws(1)));
        // Focusing the terminal swaps the pair in member order.
        assert!(strip.focus(wmember(1)));
        let (_, members, focused) = group_of(&strip, 0);
        assert_eq!(members, vec![wmember(1), TabMember::File(ws(1))]);
        assert_eq!(focused, wmember(1));
        assert_eq!(strip.slots()[1], Slot::Single(wmember(2)));
    }

    #[test]
    fn tab_strip_file_member_lands_first_in_a_group() {
        let mut strip = fixture(3);
        // Group (1, 2) focused on 1, then open a file in 1.
        assert!(strip.group(1, 0, Some(wmember(1))));
        assert!(strip.ensure_file_member(ws(1)));
        let (_, members, focused) = group_of(&strip, 0);
        assert_eq!(
            members,
            vec![TabMember::File(ws(1)), wmember(1), wmember(2)],
            "file first, its terminal second, the other workspace last"
        );
        assert_eq!(focused, TabMember::File(ws(1)));
        // Swapping to the terminal keeps the file icon first after it.
        assert!(strip.focus(wmember(1)));
        let (_, members, focused) = group_of(&strip, 0);
        assert_eq!(
            members,
            vec![wmember(1), TabMember::File(ws(1)), wmember(2)]
        );
        assert_eq!(focused, wmember(1));

        // Same when the focused workspace is not the group's first member.
        let mut strip = fixture(3);
        assert!(strip.group(0, 1, Some(wmember(2))));
        assert!(strip.ensure_file_member(ws(2)));
        let (_, members, focused) = group_of(&strip, 0);
        assert_eq!(
            members,
            vec![TabMember::File(ws(2)), wmember(2), wmember(1)]
        );
        assert_eq!(focused, TabMember::File(ws(2)));
    }

    #[test]
    fn tab_strip_file_member_extracts_like_any_member() {
        let mut strip = fixture(3);
        assert!(strip.ensure_file_member(ws(1)));
        // Drag the file member out: it becomes a plain tab of its own, and
        // the terminal member is a plain tab at the group's old position.
        assert!(strip.extract(TabMember::File(ws(1)), 3));
        assert_eq!(strip.slots()[3], Slot::Single(TabMember::File(ws(1))));
        assert_eq!(strip.slots()[0], Slot::Single(wmember(1)));
    }

    #[test]
    fn tab_strip_file_member_joins_a_group_from_its_own_tab() {
        let mut strip = fixture(3);
        assert!(strip.ensure_file_member(ws(1)));
        assert!(strip.extract(TabMember::File(ws(1)), 3));
        assert!(strip.group(1, 0, Some(wmember(2))));
        // Slots: (1, 2), 3, File(1). Dragging File(1) onto the group's center
        // is a join only from a group, so first group File(1) with 3 by
        // dragging its whole tab, then move it as a member.
        assert!(strip.group(2, 1, None));
        assert!(strip.join(TabMember::File(ws(1)), 0, Some(wmember(1))));
        let (_, members, focused) = group_of(&strip, 0);
        assert_eq!(
            members,
            vec![wmember(1), wmember(2), TabMember::File(ws(1))]
        );
        assert_eq!(focused, wmember(1));
    }

    #[test]
    fn tab_strip_removing_the_file_member_dissolves_back_to_a_plain_tab() {
        let mut strip = fixture(2);
        assert!(strip.ensure_file_member(ws(2)));
        assert!(strip.remove_file_member(ws(2)));
        assert!(!strip.remove_file_member(ws(2)), "already gone");
        assert_eq!(strip.slots(), singles(&[1, 2]));
    }

    #[test]
    fn tab_strip_closing_a_workspace_removes_both_its_members() {
        let mut strip = fixture(3);
        assert!(strip.ensure_file_member(ws(1)));
        assert!(strip.extract(TabMember::File(ws(1)), 3));
        // Slots: 1, 2, 3, File(1). Closing workspace 1 takes its file member
        // with it and selects the following slot's member.
        let outcome = strip.close(ws(1));
        assert_eq!(outcome.selected_after, Some(wmember(2)));
        assert_eq!(strip.slots(), singles(&[2, 3]));
        assert!(!strip.contains(TabMember::File(ws(1))));
    }

    #[test]
    fn tab_strip_ungroup_splits_file_and_terminal_into_plain_tabs() {
        let mut strip = fixture(2);
        assert!(strip.ensure_file_member(ws(1)));
        assert!(strip.ungroup(0));
        assert_eq!(
            strip.slots(),
            vec![
                Slot::Single(TabMember::File(ws(1))),
                Slot::Single(wmember(1)),
                Slot::Single(wmember(2)),
            ]
        );
    }
}
