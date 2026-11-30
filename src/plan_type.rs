//! The `Plan` type — a `module name -> [ItemId]` mapping with per-id
//! rationales. Kept in a leaf module so the placement passes in `carve`,
//! `cluster`, and `refine` can consume it without depending on the `plan`
//! aggregator that orchestrates them.

use crate::item::ItemId;
use std::collections::BTreeMap;

#[derive(Default, Debug)]
pub struct Plan {
    pub assignments: BTreeMap<String, Vec<ItemId>>,
    pub rationale: BTreeMap<ItemId, String>,
}

impl Plan {
    pub fn assign(&mut self, module: &str, id: ItemId, rationale: impl Into<String>) {
        self.assignments
            .entry(module.to_string())
            .or_default()
            .push(id);
        self.rationale.insert(id, rationale.into());
    }
}
