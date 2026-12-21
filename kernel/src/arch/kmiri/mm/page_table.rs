//! The format of KMiri's page tables: four levels of 512 entries of 8 bytes.
//! An entry holds a physical address and the flags below.
pub(crate) const PAGE_SHIFT: usize = 12;
pub(crate) const INDEX_BITS: usize = 9;
pub(crate) const PHYSICAL_BITS: usize = 52;
pub(crate) const ADDRESS_MASK: u64 = (1 << PHYSICAL_BITS) - (1 << PAGE_SHIFT);

pub(crate) const PRESENT: u64 = 1;
pub(crate) const WRITABLE: u64 = 1 << 1;
pub(crate) const USER: u64 = 1 << 2;
/// The two cache flags, which have no effect: the machine has no caches.
pub(crate) const WRITE_THROUGH: u64 = 1 << 3;
pub(crate) const CACHE_DISABLE: u64 = 1 << 4;
pub(crate) const ACCESSED: u64 = 1 << 5;
pub(crate) const DIRTY: u64 = 1 << 6;
/// Above the last level: the entry maps a page itself.
pub(crate) const LARGE: u64 = 1 << 7;
pub(crate) const GLOBAL: u64 = 1 << 8;
pub(crate) const NO_EXECUTE: u64 = 1 << 63;

const fn index(address: u64, level: usize) -> usize {
    ((address >> (PAGE_SHIFT + INDEX_BITS * level)) as usize) & ((1 << INDEX_BITS) - 1)
}

#[inline(always)]
pub(crate) const fn is_leaf(level: usize, entry: u64) -> bool {
    level == 0 || entry & LARGE != 0
}

/// The table that `entry` of a table of `level` refers to, if it does.
#[inline(always)]
pub(crate) const fn table_address(level: usize, entry: u64) -> Option<u64> {
    if entry & PRESENT == 0 || is_leaf(level, entry) {
        None
    } else {
        Some(entry & ADDRESS_MASK)
    }
}

/// From `table` of level `start` down to the table of level `target` for
/// `address`: `descend` gets a table, the index of the entry and the table's
/// level, and gives the next table.
pub(crate) fn walk_to_level<Table>(
    table: Table,
    address: u64,
    start: usize,
    target: usize,
    mut descend: impl FnMut(Table, usize, usize) -> Option<Table>,
) -> Option<Table> {
    if target > start {
        return None;
    }
    (target + 1..=start).rev().try_fold(table, |table, level| {
        descend(table, index(address, level), level)
    })
}
