use std::collections::HashSet;

use serde::{Deserialize, Serialize};

pub const MAX_DEPTH: usize = 3;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Project {
    pub id: i64,
    pub name: String,
    pub folder: Option<String>,
    pub children: Vec<Node>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Node {
    pub id: i64,
    pub name: String,
    pub children: Vec<Node>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Row {
    pub id: i64,
    pub name: String,
    pub depth: usize,
    pub has_children: bool,
    pub is_project: bool,
    pub folder: Option<String>,
}

pub fn rows(tree: &[Project], expanded: &HashSet<i64>) -> Vec<Row> {
    let mut out = Vec::new();
    for project in tree {
        out.push(Row {
            id: project.id,
            name: project.name.clone(),
            depth: 0,
            has_children: !project.children.is_empty(),
            is_project: true,
            folder: project.folder.clone(),
        });
        if expanded.contains(&project.id) {
            push_children(&project.children, 1, expanded, &mut out);
        }
    }
    out
}

fn push_children(nodes: &[Node], depth: usize, expanded: &HashSet<i64>, out: &mut Vec<Row>) {
    for node in nodes {
        out.push(Row {
            id: node.id,
            name: node.name.clone(),
            depth,
            has_children: !node.children.is_empty(),
            is_project: false,
            folder: None,
        });
        if expanded.contains(&node.id) {
            push_children(&node.children, depth + 1, expanded, out);
        }
    }
}

pub fn can_add(depth: usize) -> bool {
    depth < MAX_DEPTH
}

pub fn valid_name(raw: &str) -> Option<&str> {
    let trimmed = raw.trim();
    (!trimmed.is_empty()).then_some(trimmed)
}

pub fn depth_of(tree: &[Project], id: i64) -> Option<usize> {
    tree.iter().find_map(|project| {
        if project.id == id {
            return Some(0);
        }
        depth_in(&project.children, id, 1)
    })
}

fn depth_in(nodes: &[Node], id: i64, depth: usize) -> Option<usize> {
    nodes.iter().find_map(|node| {
        if node.id == id {
            return Some(depth);
        }
        depth_in(&node.children, id, depth + 1)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn node(id: i64, name: &str, children: Vec<Node>) -> Node {
        Node {
            id,
            name: name.to_string(),
            children,
        }
    }

    fn project(id: i64, name: &str, folder: Option<&str>, children: Vec<Node>) -> Project {
        Project {
            id,
            name: name.to_string(),
            folder: folder.map(str::to_string),
            children,
        }
    }

    fn ids(rows: &[Row]) -> Vec<(i64, usize)> {
        rows.iter().map(|row| (row.id, row.depth)).collect()
    }

    fn sample_tree() -> Vec<Project> {
        vec![
            project(
                1,
                "Alpha",
                Some("/tmp/alpha"),
                vec![
                    node(10, "Backend", vec![node(100, "API", vec![])]),
                    node(11, "Frontend", vec![]),
                ],
            ),
            project(2, "Beta", None, vec![]),
        ]
    }

    #[test]
    fn rows_list_projects_and_children_in_depth_order() {
        let expanded: HashSet<i64> = [1, 10].into_iter().collect();
        let out = rows(&sample_tree(), &expanded);
        assert_eq!(ids(&out), vec![(1, 0), (10, 1), (100, 2), (11, 1), (2, 0)]);
        assert_eq!(out[0].name, "Alpha");
        assert!(out[0].is_project);
        assert_eq!(out[0].folder.as_deref(), Some("/tmp/alpha"));
        assert!(out[0].has_children);
        assert!(!out[1].is_project);
        assert_eq!(out[1].folder, None);
        assert!(out[1].has_children);
        assert!(!out[2].has_children);
        assert!(!out[3].has_children);
        assert!(!out[4].has_children);
    }

    #[test]
    fn rows_skip_the_subtree_of_collapsed_nodes() {
        let expanded: HashSet<i64> = [1].into_iter().collect();
        assert_eq!(
            ids(&rows(&sample_tree(), &expanded)),
            vec![(1, 0), (10, 1), (11, 1), (2, 0)]
        );
        assert_eq!(
            ids(&rows(&sample_tree(), &HashSet::new())),
            vec![(1, 0), (2, 0)]
        );
    }

    #[test]
    fn can_add_is_true_below_the_limit_and_false_at_it() {
        for depth in 0..=2 {
            assert!(can_add(depth));
        }
        assert!(!can_add(3));
        assert!(!can_add(MAX_DEPTH));
        assert_eq!(MAX_DEPTH, 3);
    }

    #[test]
    fn valid_name_trims_and_refuses_blank_input() {
        assert_eq!(valid_name("  Notes \n"), Some("Notes"));
        assert_eq!(valid_name("x"), Some("x"));
        assert_eq!(valid_name(""), None);
        assert_eq!(valid_name("   \t"), None);
    }

    #[test]
    fn rows_flatten_four_levels() {
        let tree = vec![project(
            1,
            "P",
            None,
            vec![node(2, "a", vec![node(3, "b", vec![node(4, "c", vec![])])])],
        )];
        let expanded: HashSet<i64> = [1, 2, 3].into_iter().collect();
        assert_eq!(
            ids(&rows(&tree, &expanded)),
            vec![(1, 0), (2, 1), (3, 2), (4, 3)]
        );
    }

    #[test]
    fn depth_of_finds_every_node_and_rejects_unknown_ids() {
        let tree = sample_tree();
        assert_eq!(depth_of(&tree, 1), Some(0));
        assert_eq!(depth_of(&tree, 10), Some(1));
        assert_eq!(depth_of(&tree, 100), Some(2));
        assert_eq!(depth_of(&tree, 2), Some(0));
        assert_eq!(depth_of(&tree, 999), None);
    }
}
