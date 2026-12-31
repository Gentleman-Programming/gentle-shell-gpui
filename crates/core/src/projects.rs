use std::collections::HashSet;

use serde::{Deserialize, Serialize};

pub const MAX_DEPTH: usize = 3;

/// The status of a project or node, stored by name so a later state can be
/// inserted.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    NotStarted,
    InProgress,
    Finished,
    Cancelled,
}

impl Status {
    pub fn all() -> [Self; 4] {
        [
            Self::NotStarted,
            Self::InProgress,
            Self::Finished,
            Self::Cancelled,
        ]
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::NotStarted => "NotStarted",
            Self::InProgress => "InProgress",
            Self::Finished => "Finished",
            Self::Cancelled => "Cancelled",
        }
    }

    pub fn parse(name: &str) -> Option<Self> {
        Self::all()
            .into_iter()
            .find(|status| status.as_str() == name)
    }
}

/// What a node with children shows in place of a status of its own: its
/// descendants' statuses, each circle standing for one rule.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rollup {
    /// Some descendant is not started.
    pub not_started: bool,
    /// Some descendant is in progress.
    pub in_progress: bool,
    /// Some descendant is finished (false without descendants).
    pub some_finished: bool,
    /// Some descendant is cancelled.
    pub cancelled: bool,
}

impl Rollup {
    /// All four circles empty: nothing counted yet.
    pub const EMPTY: Self = Self {
        not_started: false,
        in_progress: false,
        some_finished: false,
        cancelled: false,
    };

    /// Fold one descendant's status in. In circle order: not started, in
    /// progress, finished, cancelled.
    fn push(&mut self, status: Status) {
        match status {
            Status::NotStarted => self.not_started = true,
            Status::InProgress => self.in_progress = true,
            Status::Finished => self.some_finished = true,
            Status::Cancelled => self.cancelled = true,
        }
    }

    /// The circles, checked (`true`) or empty, in display order. The green
    /// and red circles need every leaf finished or cancelled: a leaf still
    /// not started or in progress keeps them off, whatever else is done.
    pub fn circles(self) -> [bool; 4] {
        let pending = self.not_started || self.in_progress;
        [
            self.not_started,
            self.in_progress,
            !pending && self.some_finished,
            !pending && self.cancelled,
        ]
    }
}

/// Summarize the leaves below `children` (nodes without children of their
/// own, at any depth) by the status `status_of` gives each of them; a node
/// with children has no status of its own, since it shows this summary.
/// Circle 1 when some leaf is not started, circle 2 when some is in
/// progress, circle 3 when some is finished, circle 4 when some is
/// cancelled. The first two follow their own rule; the last two come on
/// only once no leaf is not started or in progress ([`Rollup::circles`]).
pub fn rollup_children(children: &[Node], status_of: &impl Fn(i64) -> Status) -> Rollup {
    let mut rollup = Rollup::EMPTY;
    fold_leaves(children, status_of, &mut rollup);
    rollup
}

fn fold_leaves(nodes: &[Node], status_of: &impl Fn(i64) -> Status, rollup: &mut Rollup) {
    for node in nodes {
        if node.children.is_empty() {
            rollup.push(status_of(node.id));
        }
        fold_leaves(&node.children, status_of, rollup);
    }
}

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

    fn by(map: &[(i64, Status)]) -> impl Fn(i64) -> Status + '_ {
        move |id| {
            map.iter()
                .find(|(known, _)| *known == id)
                .map_or(Status::NotStarted, |(_, status)| *status)
        }
    }

    fn rollup_of(children: &[Node], map: &[(i64, Status)]) -> Rollup {
        rollup_children(children, &by(map))
    }

    #[test]
    fn a_node_without_descendants_has_no_circle_checked() {
        assert_eq!(rollup_of(&[], &[]), Rollup::EMPTY);
        assert!(!rollup_of(&[], &[]).some_finished);
    }

    #[test]
    fn each_circle_follows_its_own_rule() {
        let children = vec![
            node(1, "a", vec![]),
            node(2, "b", vec![]),
            node(3, "c", vec![]),
            node(4, "d", vec![]),
        ];
        // The others are finished: a stored status lights up no other circle
        // but the finished one, which follows its own rule, and needs every
        // leaf final.
        assert_eq!(
            rollup_of(
                &children,
                &[
                    (1, Status::NotStarted),
                    (2, Status::Finished),
                    (3, Status::Finished),
                    (4, Status::Finished)
                ]
            )
            .circles(),
            [true, false, false, false]
        );
        assert_eq!(
            rollup_of(
                &children,
                &[
                    (1, Status::Finished),
                    (2, Status::InProgress),
                    (3, Status::Finished),
                    (4, Status::Finished)
                ]
            )
            .circles(),
            [false, true, false, false]
        );
        assert_eq!(
            rollup_of(
                &children,
                &[
                    (1, Status::Finished),
                    (2, Status::Finished),
                    (3, Status::Cancelled),
                    (4, Status::Finished)
                ]
            )
            .circles(),
            [false, false, true, true]
        );
        // All finished lights only the finished circle, not this one.
        assert_eq!(
            rollup_of(
                &children,
                &[
                    (1, Status::Finished),
                    (2, Status::Finished),
                    (3, Status::Finished),
                    (4, Status::Finished)
                ]
            )
            .circles(),
            [false, false, true, false]
        );
        // A status nobody stored reads as Not Started.
        assert_eq!(
            rollup_of(&children, &[(1, Status::Finished)]).circles(),
            [true, false, false, false]
        );
    }

    /// A folder row shows green or red only once every leaf under it is
    /// finished or cancelled; one leaf not started or in progress keeps them
    /// off.
    #[test]
    fn green_and_red_need_every_leaf_final() {
        let children = vec![
            node(1, "a", vec![]),
            node(2, "b", vec![]),
            node(3, "c", vec![]),
        ];
        let one_pending = |pending: Status| {
            rollup_of(
                &children,
                &[(1, pending), (2, Status::Finished), (3, Status::Cancelled)],
            )
            .circles()
        };
        assert_eq!(one_pending(Status::NotStarted), [true, false, false, false]);
        assert_eq!(one_pending(Status::InProgress), [false, true, false, false]);
        assert_eq!(
            rollup_of(
                &children,
                &[
                    (1, Status::Cancelled),
                    (2, Status::Finished),
                    (3, Status::Cancelled)
                ]
            )
            .circles(),
            [false, false, true, true]
        );
    }

    #[test]
    fn the_finished_circle_needs_one_descendant_finished() {
        let children = vec![node(1, "a", vec![]), node(2, "b", vec![])];
        assert_eq!(
            rollup_of(&children, &[(1, Status::Finished), (2, Status::Finished)]).circles(),
            [false, false, true, false]
        );
        // One finished, one not: the circles of the status the other leaf
        // has; the finished circle waits for every leaf.
        assert_eq!(
            rollup_of(&children, &[(1, Status::Finished)]).circles(),
            [true, false, false, false]
        );
        assert_eq!(
            rollup_of(&children, &[(1, Status::Finished), (2, Status::Cancelled)]).circles(),
            [false, false, true, true]
        );
        assert_eq!(
            rollup_of(&children, &[(1, Status::Finished), (2, Status::InProgress)]).circles(),
            [false, true, false, false]
        );
    }

    #[test]
    fn a_node_with_children_adds_no_status_of_its_own() {
        // All leaves finished: the middle node's own Not Started is not
        // counted, or the first circle would come on too.
        let children = vec![
            node(1, "done", vec![]),
            node(2, "parent", vec![node(20, "done too", vec![])]),
        ];
        assert_eq!(
            rollup_of(&children, &[(1, Status::Finished), (20, Status::Finished)]).circles(),
            [false, false, true, false]
        );
        assert_eq!(
            rollup_of(&children, &[(1, Status::Finished), (2, Status::Finished)]).circles(),
            [true, false, false, false],
            "a leaf without a stored status counts as Not Started"
        );
    }

    #[test]
    fn several_circles_can_be_checked_at_once() {
        let children = vec![
            node(1, "a", vec![]),
            node(2, "b", vec![]),
            node(3, "c", vec![]),
            node(4, "d", vec![]),
        ];
        assert_eq!(
            rollup_of(
                &children,
                &[
                    (1, Status::NotStarted),
                    (2, Status::InProgress),
                    (3, Status::Finished),
                    (4, Status::Cancelled)
                ]
            )
            .circles(),
            [true, true, false, false]
        );
    }

    #[test]
    fn descendants_count_at_every_depth() {
        let tree = [project(
            1,
            "P",
            None,
            vec![node(
                10,
                "task",
                vec![
                    node(100, "sub", vec![node(1000, "leaf", vec![])]),
                    node(101, "done", vec![]),
                ],
            )],
        )];
        let map = [
            (10, Status::Finished),
            (100, Status::Finished),
            (1000, Status::InProgress),
            (101, Status::Finished),
        ];
        // The project and the task see the same leaves, three and two levels
        // down: one in progress, one finished. The subtask, one leaf.
        assert_eq!(
            rollup_of(&tree[0].children, &map).circles(),
            [false, true, false, false]
        );
        assert_eq!(
            rollup_of(&tree[0].children[0].children, &map).circles(),
            [false, true, false, false]
        );
        assert_eq!(
            rollup_of(&tree[0].children[0].children[0].children, &map).circles(),
            [false, true, false, false]
        );
        // A status nobody stored reads as NotStarted, at any depth.
        assert_eq!(
            rollup_of(&tree[0].children, &[(101, Status::Finished)]).circles(),
            [true, false, false, false]
        );
    }
}
