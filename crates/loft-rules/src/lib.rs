//! Pure rules over records: order and permission. No I/O.

mod members;

pub use members::Members;

use std::cmp::Ordering;

use loft_data::{InvitePolicy, Position, Role};

/// The order of a room's history, the same on every device. It ignores the claimed
/// time, because a sender can set any time.
pub fn history_order(a: &Position, b: &Position) -> Ordering {
    a.clock.cmp(&b.clock).then(a.hash.cmp(&b.hash))
}

/// The clock for a new record, given the highest clock seen in the room. `None` if the
/// clock is used up, which happens only if someone sent a false value.
pub fn next_clock(highest_seen: Option<u64>) -> Option<u64> {
    highest_seen.map_or(Some(0), |clock| clock.checked_add(1))
}

/// The public relays are a gift of others, so only small files may use one.
pub const MAX_RELAYED: u64 = 5 * 1024 * 1024;

/// May a file of this size go over a path? Both sides ask, for each chunk.
pub fn may_travel(size: u64, direct: bool) -> bool {
    direct || size <= MAX_RELAYED
}

/// May this role invite and approve new people?
pub fn may_approve(role: Role, policy: InvitePolicy) -> bool {
    match role {
        Role::Founder | Role::Admin => true,
        Role::Member => policy == InvitePolicy::Members,
    }
}

/// May `actor` remove someone with the role `target`? Leaving is not a removal.
pub fn may_remove(actor: Role, target: Role) -> bool {
    match actor {
        Role::Founder => target != Role::Founder,
        Role::Admin => target == Role::Member,
        Role::Member => false,
    }
}

#[cfg(test)]
mod tests {
    use loft_data::RecordHash;

    use super::*;

    fn at(clock: u64, hash: u8) -> Position {
        Position { clock, hash: RecordHash([hash; 32]) }
    }

    #[test]
    fn history_sorts_by_clock_then_hash() {
        let mut history = [at(2, 1), at(1, 9), at(1, 3)];
        history.sort_by(history_order);
        assert_eq!(history, [at(1, 3), at(1, 9), at(2, 1)]);
    }

    #[test]
    fn the_clock_starts_at_zero_and_never_wraps() {
        assert_eq!(next_clock(None), Some(0));
        assert_eq!(next_clock(Some(4)), Some(5));
        assert_eq!(next_clock(Some(u64::MAX)), None);
    }

    #[test]
    fn only_small_files_use_a_relay() {
        assert!(may_travel(MAX_RELAYED, false) && may_travel(MAX_RELAYED + 1, true));
        assert!(!may_travel(MAX_RELAYED + 1, false));
    }

    #[test]
    fn members_approve_only_if_the_space_allows_it() {
        assert!(!may_approve(Role::Member, InvitePolicy::default()));
        assert!(may_approve(Role::Member, InvitePolicy::Members));
        assert!(may_approve(Role::Admin, InvitePolicy::Admins));
    }

    #[test]
    fn nobody_removes_the_founder_and_members_remove_nobody() {
        for role in [Role::Founder, Role::Admin, Role::Member] {
            assert!(!may_remove(role, Role::Founder));
            assert!(!may_remove(Role::Member, role));
        }
        assert!(may_remove(Role::Founder, Role::Admin));
        assert!(!may_remove(Role::Admin, Role::Admin));
        assert!(may_remove(Role::Admin, Role::Member));
    }
}
