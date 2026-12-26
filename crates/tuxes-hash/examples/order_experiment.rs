//! cargo run -p tuxes-hash --release --example order_experiment
//! Compare one directory with precomputed child fingerprints. Each step
//! updates the index and combines its children once. No file I/O is timed.

use std::collections::{BTreeMap, HashMap};
use std::hint::black_box;
use std::path::PathBuf;
use std::time::Instant;
use tuxes_hash::NodeHash;

type Change = (PathBuf, Option<NodeHash>);

#[derive(Clone)]
enum Cache {
    Resort(HashMap<PathBuf, NodeHash>),
    Ordered(BTreeMap<PathBuf, NodeHash>),
    Recorded {
        positions: HashMap<PathBuf, usize>,
        slots: Vec<Option<(PathBuf, NodeHash)>>,
    },
}

impl Cache {
    fn change(&mut self, (path, hash): &Change) {
        match self {
            Self::Resort(map) => {
                if let Some(hash) = hash {
                    map.insert(path.clone(), *hash);
                } else {
                    map.remove(path);
                }
            }
            Self::Ordered(map) => {
                if let Some(hash) = hash {
                    map.insert(path.clone(), *hash);
                } else {
                    map.remove(path);
                }
            }
            Self::Recorded { positions, slots } => {
                if let Some(hash) = hash {
                    if let Some(&i) = positions.get(path) {
                        slots[i].as_mut().expect("live slot").1 = *hash;
                    } else {
                        positions.insert(path.clone(), slots.len());
                        slots.push(Some((path.clone(), *hash)));
                    }
                } else if let Some(i) = positions.remove(path) {
                    // Keep surviving positions stable. Reintroduced paths append.
                    slots[i] = None;
                }
            }
        }
    }

    fn root(&self) -> NodeHash {
        // Mirror NodeHash::of_children for the other two traversal orders.
        let mut hasher = blake3::Hasher::new();
        let mut visit = |path: &PathBuf, hash: &NodeHash| {
            hasher.update(path.as_os_str().as_encoded_bytes());
            hasher.update(hash.as_bytes());
        };
        match self {
            Self::Ordered(map) => return NodeHash::of_children(map),
            Self::Resort(map) => {
                let mut entries: Vec<_> = map.iter().collect();
                entries.sort_unstable_by_key(|(path, _)| *path);
                for (path, hash) in entries {
                    visit(path, hash);
                }
            }
            Self::Recorded { slots, .. } => {
                for (path, hash) in slots.iter().flatten() {
                    visit(path, hash);
                }
            }
        }
        NodeHash::from_bytes(*hasher.finalize().as_bytes())
    }

    fn run(&mut self, steps: &[Vec<Change>]) -> NodeHash {
        let mut last = None;
        for batch in steps {
            for change in batch {
                self.change(change);
            }
            last = Some(black_box(self.root()));
        }
        last.expect("every scenario has at least one batch")
    }
}

fn file(id: usize) -> Change {
    (
        format!("f{id:06}.rs").into(),
        Some(NodeHash::of_content(&(id as u64).to_le_bytes())),
    )
}

fn layouts() -> [Cache; 3] {
    [
        Cache::Resort(HashMap::new()),
        Cache::Ordered(BTreeMap::new()),
        Cache::Recorded {
            positions: HashMap::new(),
            slots: Vec::new(),
        },
    ]
}

// Start each trial with the same logical snapshot. Rotate timing order
// between batches. Cloning the initial snapshot and dropping it are untimed.
fn compare(name: &str, initial: &[Cache; 3], steps: Vec<Vec<Change>>, repeats: usize) {
    let [resort, ordered, recorded] = initial.clone().map(|mut cache| cache.run(&steps));
    assert_eq!(resort, ordered);
    let mut times = [Vec::new(), Vec::new(), Vec::new()];
    for round in 0..24 {
        for i in 0..3 {
            let method = (i + round) % 3;
            let mut trials = vec![initial[method].clone(); repeats];
            for trial in &mut trials {
                if let Cache::Recorded { slots, .. } = trial {
                    // Cloning drops spare capacity. Leave room for two warm insertions.
                    if !slots.is_empty() {
                        slots.reserve(2);
                    }
                }
            }
            let start = Instant::now();
            for trial in &mut trials {
                trial.run(black_box(&steps));
            }
            let us = start.elapsed().as_secs_f64() * 1e6 / repeats as f64;
            if round >= 3 {
                times[method].push(us);
            }
        }
    }
    let [a, b, c] = times.map(|mut samples| {
        samples.sort_by(f64::total_cmp);
        samples[samples.len() / 2]
    });
    println!(
        "{name:<17} {a:9.2} {b:9.2} {c:9.2}   {}",
        if ordered == recorded { "yes" } else { "no" }
    );
}

fn main() {
    for n in [16, 4096] {
        println!(
            "\n{n} children, median µs per scenario. Does recorded order match a fresh build?"
        );
        println!("Scenario             Re-sort   Ordered  Recorded   Match");
        let repeats = if n == 16 { 128 } else { 2 };
        let mut caches = layouts();
        // Odd stride permutes a power-of-two set without random seeds.
        let cold = (0..n).map(|i| file(2 * ((i * 317) % n + 1))).collect();
        compare("Cold, shuffled", &caches, vec![cold], repeats);
        // Give recorded order the best starting case, a sorted snapshot.
        for i in 1..=n {
            for cache in &mut caches {
                cache.change(&file(2 * i));
            }
        }
        let run = |name, steps| compare(name, &caches, steps, repeats);
        let edit = |id| (file(id).0, Some(NodeHash::of_content(b"updated")));
        let remove = |id| (file(id).0, None);
        run("Edit", vec![vec![edit(n)]]);
        run("Edit 8", vec![(1..=8).map(|i| edit(i * n / 4)).collect()]);
        run("Add first", vec![vec![file(1)]]);
        run("Add middle", vec![vec![file(n + 1)]]);
        run("Add last", vec![vec![file(n * 2 + 1)]]);
        run("Delete", vec![vec![remove(n)]]);
        run("Rename", vec![vec![remove(n), (file(n + 1).0, file(n).1)]]);
        run(
            "Branch A-B-A",
            vec![vec![remove(n), file(n + 1)], vec![remove(n + 1), file(n)]],
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_insertion_orders_match_a_clean_build_only_for_canonical_layouts() {
        let [_, mut fresh, _] = layouts();
        let expected = fresh.run(&[vec![file(1), file(2), file(3)]]);
        let orders = [
            [1, 2, 3],
            [1, 3, 2],
            [2, 1, 3],
            [2, 3, 1],
            [3, 1, 2],
            [3, 2, 1],
        ];
        for order in orders {
            let batch = [order.map(file).to_vec()];
            let [resorted, ordered, recorded] = layouts().map(|mut cache| cache.run(&batch));
            assert_eq!(resorted, expected);
            assert_eq!(ordered, expected);
            assert_eq!(recorded == expected, order == [1, 2, 3]);
        }
    }

    #[test]
    fn history_is_observable_even_with_identical_final_files() {
        let [mut resorted, mut sorted, mut appended] = layouts();
        for i in [0, 2, 4] {
            for cache in [&mut sorted, &mut appended, &mut resorted] {
                cache.change(&file(i));
            }
        }
        assert_eq!(appended.root(), sorted.root());
        let original = sorted.root();
        for change in [(file(2).0, None), file(2)] {
            for cache in [&mut sorted, &mut appended, &mut resorted] {
                cache.change(&change);
            }
            assert_eq!(resorted.root(), sorted.root());
        }
        assert_eq!(sorted.root(), original);
        assert_ne!(appended.root(), original);
    }
}
