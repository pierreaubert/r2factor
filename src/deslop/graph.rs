//! Strongly connected components over a small directed graph (Kosaraju,
//! iterative so deep graphs do not overflow the stack).

use std::collections::{BTreeMap, BTreeSet};

/// Components of `edges`, each sorted, in a deterministic order.
pub fn strongly_connected(edges: &BTreeMap<String, BTreeSet<String>>) -> Vec<Vec<String>> {
    let mut nodes: BTreeSet<String> = edges.keys().cloned().collect();
    for targets in edges.values() {
        nodes.extend(targets.iter().cloned());
    }
    // First pass: finishing order.
    let mut visited: BTreeSet<String> = BTreeSet::new();
    let mut order: Vec<String> = Vec::new();
    for start in &nodes {
        if visited.contains(start) {
            continue;
        }
        let mut stack: Vec<(String, bool)> = vec![(start.clone(), false)];
        while let Some((node, finishing)) = stack.pop() {
            if finishing {
                order.push(node);
                continue;
            }
            if !visited.insert(node.clone()) {
                continue;
            }
            stack.push((node.clone(), true));
            if let Some(targets) = edges.get(&node) {
                for target in targets {
                    if !visited.contains(target) {
                        stack.push((target.clone(), false));
                    }
                }
            }
        }
    }
    // Second pass on the reversed graph, in reverse finishing order.
    let mut reversed: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for (from, targets) in edges {
        for to in targets {
            reversed.entry(to.clone()).or_default().insert(from.clone());
        }
    }
    let mut assigned: BTreeSet<String> = BTreeSet::new();
    let mut components = Vec::new();
    for start in order.into_iter().rev() {
        if assigned.contains(&start) {
            continue;
        }
        let mut component = Vec::new();
        let mut stack = vec![start];
        while let Some(node) = stack.pop() {
            if !assigned.insert(node.clone()) {
                continue;
            }
            component.push(node.clone());
            if let Some(targets) = reversed.get(&node) {
                for target in targets {
                    if !assigned.contains(target) {
                        stack.push(target.clone());
                    }
                }
            }
        }
        component.sort();
        components.push(component);
    }
    components.sort();
    components
}

#[cfg(test)]
mod tests {
    use super::*;

    fn edges(pairs: &[(&str, &str)]) -> BTreeMap<String, BTreeSet<String>> {
        let mut out: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        for (a, b) in pairs {
            out.entry((*a).to_string())
                .or_default()
                .insert((*b).to_string());
        }
        out
    }

    #[test]
    fn cycle_is_one_component() {
        let components = strongly_connected(&edges(&[("a", "b"), ("b", "c"), ("c", "a"), ("c", "d")]));
        assert!(components.contains(&vec!["a".into(), "b".into(), "c".into()]), "{components:?}");
        assert!(components.contains(&vec!["d".into()]), "{components:?}");
    }
}
