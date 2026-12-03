//! CONTRAST (contrast-perf, D3b from ContrastOptimized `render/document_root_index.rs`):
//! a document-space grid of the page's root shapes, so that a zoom change re-indexes
//! only the roots near the new interest area instead of every root (the zoom-end
//! `rebuild_tile_index` was O(root shapes): ~180 ms on 10k roots in a debug build).
//!
//! Membership is by the root's extended rect at scale 1. The grid is a conservative
//! filter only — the exact tiles still come from `get_tiles_for_shape` — so a root
//! must never be missing from the cells its extrect covers. It is built by a full pass
//! the first time it is needed and kept current from the touched shapes (each touched
//! id refreshes its root ancestor); `invalidate()` forces the next full pass.

use crate::math::Rect;
use crate::uuid::Uuid;
use std::collections::{HashMap, HashSet};

/// Document units per cell.
pub const CELL_SIZE: f32 = 512.0;
/// A root spanning more cells than this is kept out of the grid and always a candidate.
const MAX_CELLS_PER_ROOT: i64 = 64;
/// A query spanning more cells than this answers `None` (the caller scans every root).
const MAX_QUERY_CELLS: i64 = 4096;

type CellRect = (i32, i32, i32, i32);

fn cells_of(rect: &Rect) -> Option<CellRect> {
    if !(rect.left.is_finite()
        && rect.top.is_finite()
        && rect.right.is_finite()
        && rect.bottom.is_finite())
        || rect.left > rect.right
        || rect.top > rect.bottom
    {
        return None;
    }
    let cell = |v: f32| {
        (v / CELL_SIZE)
            .floor()
            .clamp(i32::MIN as f32, i32::MAX as f32) as i32
    };
    Some((
        cell(rect.left),
        cell(rect.top),
        cell(rect.right),
        cell(rect.bottom),
    ))
}

fn cell_count((x1, y1, x2, y2): CellRect) -> i64 {
    (x2 as i64 - x1 as i64 + 1) * (y2 as i64 - y1 as i64 + 1)
}

#[derive(Default)]
pub struct DocumentRootIndex {
    cells: HashMap<(i32, i32), HashSet<Uuid>>,
    memberships: HashMap<Uuid, CellRect>,
    /// Roots too large for the grid, or with a degenerate / non-finite extrect.
    oversized: HashSet<Uuid>,
    valid: bool,
}

impl DocumentRootIndex {
    pub fn is_valid(&self) -> bool {
        self.valid
    }

    /// Forget everything; the next use rebuilds it.
    pub fn invalidate(&mut self) {
        self.cells.clear();
        self.memberships.clear();
        self.oversized.clear();
        self.valid = false;
    }

    /// Start a full rebuild (every root is `upsert`ed next).
    pub fn reset(&mut self) {
        self.invalidate();
        self.valid = true;
    }

    #[cfg(test)]
    pub fn contains(&self, id: &Uuid) -> bool {
        self.memberships.contains_key(id) || self.oversized.contains(id)
    }

    pub fn remove(&mut self, id: &Uuid) {
        self.oversized.remove(id);
        if let Some((x1, y1, x2, y2)) = self.memberships.remove(id) {
            for x in x1..=x2 {
                for y in y1..=y2 {
                    if let Some(set) = self.cells.get_mut(&(x, y)) {
                        set.remove(id);
                        if set.is_empty() {
                            self.cells.remove(&(x, y));
                        }
                    }
                }
            }
        }
    }

    pub fn upsert(&mut self, id: Uuid, extrect: &Rect) {
        self.remove(&id);
        match cells_of(extrect) {
            Some(rect) if cell_count(rect) <= MAX_CELLS_PER_ROOT => {
                let (x1, y1, x2, y2) = rect;
                for x in x1..=x2 {
                    for y in y1..=y2 {
                        self.cells.entry((x, y)).or_default().insert(id);
                    }
                }
                self.memberships.insert(id, rect);
            }
            _ => {
                self.oversized.insert(id);
            }
        }
    }

    /// The roots whose extrect may intersect `rect` (inflated by one cell), oversized
    /// ones included; `None` when the area is too large to be worth a query.
    pub fn query(&self, rect: &Rect) -> Option<HashSet<Uuid>> {
        let (x1, y1, x2, y2) = cells_of(rect)?;
        let query = (x1 - 1, y1 - 1, x2 + 1, y2 + 1);
        if cell_count(query) > MAX_QUERY_CELLS {
            return None;
        }
        let mut result: HashSet<Uuid> = self.oversized.clone();
        let (x1, y1, x2, y2) = query;
        for x in x1..=x2 {
            for y in y1..=y2 {
                if let Some(set) = self.cells.get(&(x, y)) {
                    result.extend(set.iter().copied());
                }
            }
        }
        Some(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id(n: u64) -> Uuid {
        Uuid::from_u64_pair(0, n)
    }

    fn rect(x: f32, y: f32, w: f32, h: f32) -> Rect {
        Rect::from_xywh(x, y, w, h)
    }

    #[test]
    fn query_finds_the_roots_near_an_area() {
        let mut index = DocumentRootIndex::default();
        index.reset();
        index.upsert(id(1), &rect(0.0, 0.0, 100.0, 100.0));
        index.upsert(id(2), &rect(5000.0, 0.0, 100.0, 100.0));
        index.upsert(id(3), &rect(600.0, 0.0, 100.0, 100.0));
        let found = index.query(&rect(0.0, 0.0, 300.0, 300.0)).unwrap();
        assert!(found.contains(&id(1)));
        assert!(found.contains(&id(3))); // one cell of margin
        assert!(!found.contains(&id(2)));
    }

    #[test]
    fn moving_and_removing_update_the_cells() {
        let mut index = DocumentRootIndex::default();
        index.reset();
        index.upsert(id(1), &rect(0.0, 0.0, 100.0, 100.0));
        index.upsert(id(1), &rect(9000.0, 9000.0, 100.0, 100.0));
        assert!(!index
            .query(&rect(0.0, 0.0, 100.0, 100.0))
            .unwrap()
            .contains(&id(1)));
        assert!(index
            .query(&rect(9000.0, 9000.0, 10.0, 10.0))
            .unwrap()
            .contains(&id(1)));
        index.remove(&id(1));
        assert!(!index.contains(&id(1)));
        assert!(index
            .query(&rect(9000.0, 9000.0, 10.0, 10.0))
            .unwrap()
            .is_empty());
    }

    #[test]
    fn huge_and_degenerate_roots_are_always_candidates() {
        let mut index = DocumentRootIndex::default();
        index.reset();
        index.upsert(id(1), &rect(-100000.0, -100000.0, 200000.0, 200000.0));
        index.upsert(id(2), &Rect::new(f32::NAN, 0.0, 1.0, 1.0));
        let found = index.query(&rect(70000.0, 70000.0, 10.0, 10.0)).unwrap();
        assert!(found.contains(&id(1)) && found.contains(&id(2)));
    }

    #[test]
    fn a_huge_query_falls_back_to_a_full_scan() {
        let index = DocumentRootIndex::default();
        assert!(index
            .query(&rect(0.0, 0.0, 512.0 * 100.0, 512.0 * 100.0))
            .is_none());
    }

    #[test]
    fn the_grid_never_misses_a_root_whose_extrect_hits_the_area() {
        // deterministic pseudo-random roots and queries vs brute force
        let mut seed: u64 = 0x9e37_79b9_7f4a_7c15;
        let mut next = |m: u64| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed % m
        };
        let mut index = DocumentRootIndex::default();
        index.reset();
        let mut rects = Vec::new();
        for i in 0..800 {
            let r = rect(
                next(40000) as f32 - 20000.0,
                next(40000) as f32 - 20000.0,
                1.0 + next(3000) as f32,
                1.0 + next(3000) as f32,
            );
            index.upsert(id(i), &r);
            rects.push((id(i), r));
        }
        for _ in 0..200 {
            let q = rect(
                next(40000) as f32 - 20000.0,
                next(40000) as f32 - 20000.0,
                1.0 + next(8000) as f32,
                1.0 + next(8000) as f32,
            );
            let Some(found) = index.query(&q) else {
                continue;
            };
            for (rid, r) in &rects {
                if r.intersects(q) {
                    assert!(found.contains(rid), "missed a root hitting the query");
                }
            }
        }
    }
}
