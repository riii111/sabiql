use std::collections::hash_map::DefaultHasher;
use std::collections::{BTreeSet, HashMap, HashSet, VecDeque};
use std::hash::{Hash, Hasher};

use crate::Table;

#[derive(Debug, Clone)]
pub struct ErFkInfo {
    pub name: String,
    pub from_qualified: String,
    pub to_qualified: String,
}

#[derive(Debug, Clone)]
pub struct ErTableInfo {
    pub qualified_name: String,
    pub name: String,
    pub schema: String,
    pub foreign_keys: Vec<ErFkInfo>,
}

pub fn er_output_filename(selected: &[String], total: usize) -> String {
    if selected.is_empty() || selected.len() == total {
        "er_full.dot".to_string()
    } else if selected.len() == 1 {
        partial_er_output_filename(&selected[0])
    } else {
        let mut sorted: Vec<&String> = selected.iter().collect();
        sorted.sort();
        multi_er_output_filename(sorted.len(), sorted)
    }
}

pub fn er_output_filename_from_ordered_set(selected: &BTreeSet<String>, total: usize) -> String {
    if selected.is_empty() || selected.len() == total {
        "er_full.dot".to_string()
    } else if selected.len() == 1 {
        partial_er_output_filename(selected.first().unwrap())
    } else {
        multi_er_output_filename(selected.len(), selected.iter())
    }
}

fn partial_er_output_filename(name: &str) -> String {
    let safe: String = name
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();
    format!("er_partial_{safe}.dot")
}

fn multi_er_output_filename<'a>(
    selected_count: usize,
    selected: impl IntoIterator<Item = &'a String>,
) -> String {
    let mut hasher = DefaultHasher::new();
    selected_count.hash(&mut hasher);
    for name in selected {
        name.hash(&mut hasher);
    }
    let hash = format!("{:016x}", hasher.finish());
    format!("er_partial_multi_{selected_count}_{}.dot", &hash[..8])
}

pub fn fk_neighbors_of_seeds(
    cached_seeds: &[ErTableInfo],
    seed_names: &HashSet<&str>,
    already_cached: &HashSet<String>,
) -> Vec<String> {
    let mut result: HashSet<String> = HashSet::new();
    for table in cached_seeds {
        if !seed_names.contains(table.qualified_name.as_str()) {
            continue;
        }
        for fk in &table.foreign_keys {
            if !seed_names.contains(fk.to_qualified.as_str())
                && !already_cached.contains(&fk.to_qualified)
            {
                result.insert(fk.to_qualified.clone());
            }
        }
    }
    result.into_iter().collect()
}

pub fn fk_reachable_tables_multi(
    tables: &[ErTableInfo],
    seeds: &[String],
    max_depth: usize,
) -> Vec<ErTableInfo> {
    let mut all_visited = HashSet::new();
    for seed in seeds {
        let reachable = fk_reachable_tables(tables, seed, max_depth);
        for t in &reachable {
            all_visited.insert(t.qualified_name.clone());
        }
    }
    tables
        .iter()
        .filter(|t| all_visited.contains(&t.qualified_name))
        .cloned()
        .collect()
}

pub fn fk_reachable_tables(
    tables: &[ErTableInfo],
    seed: &str,
    max_depth: usize,
) -> Vec<ErTableInfo> {
    if !tables.iter().any(|t| t.qualified_name == seed) {
        return vec![];
    }

    // Build bidirectional adjacency map
    let mut adjacency: HashMap<&str, HashSet<&str>> = HashMap::new();
    for table in tables {
        for fk in &table.foreign_keys {
            adjacency
                .entry(fk.from_qualified.as_str())
                .or_default()
                .insert(fk.to_qualified.as_str());
            adjacency
                .entry(fk.to_qualified.as_str())
                .or_default()
                .insert(fk.from_qualified.as_str());
        }
    }

    // BFS from seed with depth limit
    let mut visited = HashSet::new();
    let mut queue = VecDeque::new();
    visited.insert(seed);
    queue.push_back((seed, 0usize));

    while let Some((current, depth)) = queue.pop_front() {
        if depth >= max_depth {
            continue;
        }
        if let Some(neighbors) = adjacency.get(current) {
            for &neighbor in neighbors {
                if visited.insert(neighbor) {
                    queue.push_back((neighbor, depth + 1));
                }
            }
        }
    }

    tables
        .iter()
        .filter(|t| visited.contains(t.qualified_name.as_str()))
        .cloned()
        .collect()
}

impl ErTableInfo {
    pub fn from_table(qualified_name: &str, table: &Table) -> Self {
        Self {
            qualified_name: qualified_name.to_string(),
            name: table.name.clone(),
            schema: table.schema.clone(),
            foreign_keys: table
                .foreign_keys
                .iter()
                .filter(|fk| fk.is_reference_resolved())
                .map(|fk| ErFkInfo {
                    name: fk.name.clone(),
                    from_qualified: format!("{}.{}", fk.from_schema, fk.from_table),
                    to_qualified: fk.referenced_table(),
                })
                .collect(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_table(name: &str, schema: &str, fks: Vec<(&str, &str)>) -> ErTableInfo {
        ErTableInfo {
            qualified_name: format!("{schema}.{name}"),
            name: name.to_string(),
            schema: schema.to_string(),
            foreign_keys: fks
                .into_iter()
                .enumerate()
                .map(|(i, (from, to))| ErFkInfo {
                    name: format!("fk_{i}"),
                    from_qualified: from.to_string(),
                    to_qualified: to.to_string(),
                })
                .collect(),
        }
    }

    mod output_filename {
        use super::*;

        #[test]
        fn ordered_set_matches_slice_filename() {
            for selected in [
                vec![],
                vec!["public.users".to_string()],
                vec![
                    "public.z_events".to_string(),
                    "public.a_accounts".to_string(),
                ],
            ] {
                let selected_set: BTreeSet<String> = selected.iter().cloned().collect();
                for total in [selected.len(), selected.len().saturating_add(1)] {
                    assert_eq!(
                        er_output_filename_from_ordered_set(&selected_set, total),
                        er_output_filename(&selected, total)
                    );
                }
            }
        }
    }

    mod from_table {
        use super::*;
        use crate::test_support::table;
        use crate::{FkAction, ForeignKey};

        fn make_table(name: &str, foreign_keys: Vec<ForeignKey>) -> Table {
            Table {
                foreign_keys,
                ..table::minimal("public", name)
            }
        }

        #[test]
        fn excludes_unresolved_foreign_keys_from_er_graph() {
            let table = make_table(
                "child",
                vec![
                    ForeignKey {
                        name: "fk_resolved".to_string(),
                        from_schema: "public".to_string(),
                        from_table: "child".to_string(),
                        from_columns: vec!["user_id".to_string()],
                        to_schema: "public".to_string(),
                        to_table: "users".to_string(),
                        to_columns: vec!["id".to_string()],
                        on_delete: FkAction::NoAction,
                        on_update: FkAction::NoAction,
                        reference_resolved: true, // parent table exists in metadata
                    },
                    ForeignKey {
                        name: "fk_unresolved".to_string(),
                        from_schema: "public".to_string(),
                        from_table: "child".to_string(),
                        from_columns: vec!["org_id".to_string()],
                        to_schema: "public".to_string(),
                        to_table: "missing_orgs".to_string(), // parent table absent
                        to_columns: vec!["id".to_string()],
                        on_delete: FkAction::NoAction,
                        on_update: FkAction::NoAction,
                        reference_resolved: false, // excluded from ER graph
                    },
                ],
            );

            let er = ErTableInfo::from_table("public.child", &table);

            assert_eq!(er.foreign_keys.len(), 1);
            assert_eq!(er.foreign_keys[0].name, "fk_resolved");
            assert_eq!(er.foreign_keys[0].to_qualified, "public.users");
        }
    }

    mod fk_reachable {
        use super::*;

        const UNLIMITED: usize = usize::MAX;

        #[test]
        fn nonexistent_seed_returns_empty() {
            let tables = vec![make_table("users", "public", vec![])];

            let result = fk_reachable_tables(&tables, "public.missing", UNLIMITED);

            assert!(result.is_empty());
        }

        #[test]
        fn seed_only_no_fks_returns_seed() {
            let tables = vec![
                make_table("users", "public", vec![]),
                make_table("posts", "public", vec![]),
            ];

            let result = fk_reachable_tables(&tables, "public.users", UNLIMITED);

            assert_eq!(result.len(), 1);
            assert_eq!(result[0].qualified_name, "public.users");
        }

        #[rstest::rstest]
        #[case::reverse_edge("public.users", 1, &["audit.posts", "public.users"])]
        #[case::two_hops("public.users", 2, &["audit.comments", "audit.posts", "public.users"])]
        #[case::forward_edges("audit.comments", UNLIMITED, &["audit.comments", "audit.posts", "public.users"])]
        fn follows_only_reachable_qualified_tables(
            #[case] seed: &str,
            #[case] depth: usize,
            #[case] expected: &[&str],
        ) {
            let tables = [
                make_table("users", "public", vec![]),
                make_table("posts", "audit", vec![("audit.posts", "public.users")]),
                make_table("comments", "audit", vec![("audit.comments", "audit.posts")]),
                make_table("users", "audit", vec![]),
            ];

            let reached = fk_reachable_tables(&tables, seed, depth);
            let mut names: Vec<_> = reached
                .iter()
                .map(|table| table.qualified_name.as_str())
                .collect();
            names.sort_unstable();

            assert_eq!(names, expected);
        }

        #[test]
        fn cyclic_fk_does_not_loop() {
            // A -> B -> A (cycle)
            let tables = vec![
                make_table("a", "public", vec![("public.a", "public.b")]),
                make_table("b", "public", vec![("public.b", "public.a")]),
            ];

            let result = fk_reachable_tables(&tables, "public.a", UNLIMITED);

            assert_eq!(result.len(), 2);
        }
    }

    mod fk_reachable_multi {
        use super::*;

        #[test]
        fn empty_seeds_returns_empty() {
            let tables = vec![make_table("users", "public", vec![])];

            let result = fk_reachable_tables_multi(&tables, &[], 1);

            assert!(result.is_empty());
        }

        #[test]
        fn single_seed_matches_single_fn() {
            let tables = vec![
                make_table("posts", "public", vec![("public.posts", "public.users")]),
                make_table("users", "public", vec![]),
                make_table("logs", "public", vec![]),
            ];

            let result = fk_reachable_tables_multi(&tables, &["public.users".to_string()], 1);

            assert_eq!(result.len(), 2);
            assert!(!result.iter().any(|t| t.qualified_name == "public.logs"));
        }

        #[test]
        fn multi_seeds_union() {
            let tables = vec![
                make_table("a", "public", vec![("public.a", "public.b")]),
                make_table("b", "public", vec![]),
                make_table("c", "public", vec![]),
                make_table("logs", "public", vec![]),
            ];
            let seeds = vec!["public.a".to_string(), "public.c".to_string()];

            let result = fk_reachable_tables_multi(&tables, &seeds, 1);

            assert_eq!(result.len(), 3);
            assert!(!result.iter().any(|t| t.qualified_name == "public.logs"));
        }

        #[test]
        fn overlap_dedup() {
            let tables = vec![
                make_table("a", "public", vec![("public.a", "public.b")]),
                make_table("b", "public", vec![]),
            ];
            let seeds = vec!["public.a".to_string(), "public.b".to_string()];

            let result = fk_reachable_tables_multi(&tables, &seeds, 1);

            assert_eq!(result.len(), 2);
        }

        #[test]
        fn invalid_seed_ignored() {
            let tables = vec![make_table("users", "public", vec![])];
            let seeds = vec!["public.users".to_string(), "public.missing".to_string()];

            let result = fk_reachable_tables_multi(&tables, &seeds, 1);

            assert_eq!(result.len(), 1);
            assert_eq!(result[0].qualified_name, "public.users");
        }
    }

    mod fk_neighbors_of_seeds {
        use super::*;

        fn seed_set<'a>(names: &[&'a str]) -> HashSet<&'a str> {
            names.iter().copied().collect()
        }

        fn cached_set(names: &[&str]) -> HashSet<String> {
            names.iter().map(ToString::to_string).collect()
        }

        #[test]
        fn already_cached_target_excluded() {
            let tables = vec![make_table(
                "orders",
                "public",
                vec![("public.orders", "public.users")],
            )];
            let seeds = seed_set(&["public.orders"]);
            let cached = cached_set(&["public.orders", "public.users"]);

            let result = fk_neighbors_of_seeds(&tables, &seeds, &cached);

            assert!(result.is_empty());
        }

        #[test]
        fn seed_table_itself_not_returned() {
            // orders → orders (self-ref)
            let tables = vec![make_table(
                "orders",
                "public",
                vec![("public.orders", "public.orders")],
            )];
            let seeds = seed_set(&["public.orders"]);
            let cached = cached_set(&["public.orders"]);

            let result = fk_neighbors_of_seeds(&tables, &seeds, &cached);

            assert!(result.is_empty());
        }

        #[test]
        fn non_seed_cached_table_ignored() {
            // logs has a FK but is not a seed
            let tables = vec![
                make_table("orders", "public", vec![("public.orders", "public.users")]),
                make_table("logs", "public", vec![("public.logs", "public.events")]),
            ];
            let seeds = seed_set(&["public.orders"]);
            let cached = cached_set(&["public.orders", "public.logs"]);

            let result = fk_neighbors_of_seeds(&tables, &seeds, &cached);

            assert_eq!(result, vec!["public.users".to_string()]);
        }

        #[test]
        fn no_fk_returns_empty() {
            let tables = vec![make_table("orders", "public", vec![])];
            let seeds = seed_set(&["public.orders"]);
            let cached = cached_set(&["public.orders"]);

            let result = fk_neighbors_of_seeds(&tables, &seeds, &cached);

            assert!(result.is_empty());
        }
    }
}
