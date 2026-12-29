//! How far up the ages each player has come.

use oc_core::Inventory;
use oc_protocol::{Goal, ServerMsg};

use crate::Server;

/// Having any of these means a goal is behind you.
const DONE: [(Goal, &[&str]); 7] = [
    (Goal::Wood, &["log", "pale_log", "hardwood_log"]),
    (Goal::Tools, &["wooden_pickaxe"]),
    (Goal::Stone, &["stone_pickaxe"]),
    (Goal::Furnace, &["furnace"]),
    (Goal::Iron, &["iron"]),
    (Goal::Glider, &["glider"]),
    (Goal::Steel, &["steel"]),
];

/// The first goal after the furthest one this pack shows is done.
pub(crate) fn next_goal(now: Goal, inv: &Inventory) -> Goal {
    let has = |names: &[&str]| inv.slots.iter().flatten().any(|s| names.contains(&s.item.def().name));
    let after = |i: usize| DONE.get(i + 1).map_or(Goal::Free, |(g, _)| *g);
    DONE.iter().enumerate().filter(|(_, (g, names))| *g >= now && has(names)).map(|(i, _)| after(i)).max().unwrap_or(now)
}

impl Server {
    /// Looks at a pack that changed: what's next, and whether it can fly.
    pub(crate) fn note_pack(&mut self, ci: usize) {
        let c = &mut self.clients[ci];
        let goal = next_goal(c.goal, &c.inv);
        if goal != c.goal {
            c.goal = goal;
            c.send(ServerMsg::Goal(goal));
        }
        let glider = c.inv.slots.iter().flatten().any(|s| s.item.def().name == "glider");
        if glider != c.state.can_glide {
            c.state.can_glide = glider;
            c.state_changed = true;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use oc_core::{ItemId, ItemStack};

    #[test]
    fn goals_only_go_forward() {
        let mut inv = Inventory::default();
        assert_eq!(next_goal(Goal::Wood, &inv), Goal::Wood);
        inv.slots[3] = Some(ItemStack::new(ItemId::by_name("log").unwrap(), 1));
        assert_eq!(next_goal(Goal::Wood, &inv), Goal::Tools);
        assert_eq!(next_goal(Goal::Iron, &inv), Goal::Iron);
        // Finding iron first skips what comes before it.
        inv.slots[4] = Some(ItemStack::new(ItemId::by_name("iron").unwrap(), 1));
        assert_eq!(next_goal(Goal::Tools, &inv), Goal::Glider);
        inv.slots[4] = Some(ItemStack::new(ItemId::by_name("steel").unwrap(), 1));
        assert_eq!(next_goal(Goal::Tools, &inv), Goal::Free);
    }
}
