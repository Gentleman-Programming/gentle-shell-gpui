//! Panes: what a tiling leaf shows, the factories that build the non-agent
//! kinds, and the split tree each tab lays its panes out with.

use std::path::PathBuf;
use std::rc::Rc;

use gpui_kit::assets::IconName;
use gpui_kit::*;
use serde::{Deserialize, Serialize};

/// A file pane asks to show another file in its place: a link to a local
/// Markdown file clicked in its preview. `pane` is the pane item's view.
#[derive(Clone, PartialEq, Action)]
#[action(namespace = gentle, no_json)]
pub struct ShowInPane {
    pub pane: EntityId,
    pub path: PathBuf,
}

/// A file view asks to be closed from its header's ✕. `pane` is the pane
/// item's view; the workspace closes the pane showing it.
#[derive(Clone, PartialEq, Action)]
#[action(namespace = gentle, no_json)]
pub struct CloseViewer {
    pub pane: EntityId,
}

/// The Git pane asks to show what `commit` changed in `path` (relative to
/// the repository's top level `root`), against `parent`.
#[derive(Clone, PartialEq, Action)]
#[action(namespace = gentle, no_json)]
pub struct OpenCommitDiff {
    pub root: PathBuf,
    pub path: PathBuf,
    pub commit: String,
    pub parent: Option<String>,
}

/// Open an agent tab in `cwd` and send it `prompt`.
#[derive(Clone, PartialEq, Action)]
#[action(namespace = gentle, no_json)]
pub struct AskAgent {
    pub cwd: PathBuf,
    pub prompt: String,
}

/// Open a terminal pane in `cwd`, beside the focused pane.
#[derive(Clone, PartialEq, Action)]
#[action(namespace = gentle, no_json)]
pub struct OpenTerminalAt {
    pub cwd: PathBuf,
}

/// What a pane shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PaneKind {
    /// A Gentle Shell conversation ([`crate::features::session::SessionView`]).
    Agent,
    Terminal,
    File,
    /// A repository's Git pane ([`crate::features::history::HistoryView`]).
    /// Saved as `history`, its name before it took actions.
    History,
    /// A whiteboard ([`crate::features::canvas::CanvasView`]); the pane's
    /// path is its file.
    Canvas,
    /// Gentle Tower ([`crate::features::tower::TowerView`]).
    Tower,
    /// A live browser stage; never part of a saved workspace.
    #[serde(skip)]
    Browser,
}

impl PaneKind {
    pub fn icon(self) -> IconName {
        match self {
            PaneKind::Agent => IconName::Bot,
            PaneKind::Terminal => IconName::SquareTerminal,
            PaneKind::File => IconName::FileText,
            PaneKind::History => IconName::GitGraph,
            PaneKind::Canvas => IconName::PenTool,
            PaneKind::Tower => IconName::Building2,
            PaneKind::Browser => IconName::Globe,
        }
    }
}

/// A leaf's content, whatever its kind.
pub struct PaneItem {
    pub kind: PaneKind,
    pub view: AnyView,
    /// Focused when the pane becomes the active one.
    pub focus: FocusHandle,
    /// The header and tab label, read on every render.
    pub title: Rc<dyn Fn(&App) -> SharedString>,
    /// Whether closing the pane would lose edits (file panes); `None` never does.
    pub unsaved: Option<UnsavedProbe>,
}

/// Reads a pane's "has unsaved edits" state.
pub type UnsavedProbe = Rc<dyn Fn(&App) -> bool>;

/// Builds a pane for a folder (terminal, Git) or a file (file viewer, canvas).
pub type PaneFactory = Rc<dyn Fn(PathBuf, &mut Window, &mut App) -> PaneItem>;

/// Builds the pane showing one file's changes in one commit.
pub type CommitDiffFactory = Rc<dyn Fn(&OpenCommitDiff, &mut Window, &mut App) -> PaneItem>;

/// Pane kinds other modules provide; a `None` factory makes the actions that
/// need it show a notice instead.
#[derive(Clone, Default)]
pub struct PaneFactories {
    pub terminal: Option<PaneFactory>,
    pub file: Option<PaneFactory>,
    /// A file's changes against HEAD (saved and restored as a file pane).
    pub diff: Option<PaneFactory>,
    /// What a commit changed in a file (saved and restored as a file pane).
    pub commit_diff: Option<CommitDiffFactory>,
    /// The Git pane of the repository a folder is in.
    pub history: Option<PaneFactory>,
    /// A canvas saved in a file.
    pub canvas: Option<PaneFactory>,
    /// Gentle Tower for a folder.
    pub tower: Option<PaneFactory>,
}

impl Global for PaneFactories {}

impl PaneFactories {
    pub fn get(cx: &App) -> Self {
        cx.try_global::<Self>().cloned().unwrap_or_default()
    }
}

pub type PaneId = usize;

/// How a split arranges its two children.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SplitAxis {
    /// Side by side; the divider is vertical (split right).
    Horizontal,
    /// Stacked; the divider is horizontal (split down).
    Vertical,
}

/// Spatial direction for pane navigation and resize.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PaneDirection {
    Left,
    Right,
    Up,
    Down,
}

/// Binary split tree; `L` is a live [`PaneId`] or a saved pane description.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PaneTree<L> {
    Leaf(L),
    Split {
        axis: SplitAxis,
        /// Share of the space the first child takes, `0..1`.
        ratio: f32,
        first: Box<PaneTree<L>>,
        second: Box<PaneTree<L>>,
    },
}

/// Space a divider takes between two panes; kept here so the shared pane
/// tree can compute geometry without depending on workspace layout.
pub const DIVIDER: f32 = 6.;

/// Dividers can't squeeze a pane below this share.
pub const MIN_RATIO: f32 = 0.1;

/// Rank rectangles in one coordinate space, in reading order for ties.
pub(crate) fn spatial_neighbour<L: PartialEq>(
    rects: Vec<(L, f32, f32, f32, f32)>,
    target: &L,
    direction: PaneDirection,
) -> Option<L> {
    let (fx, fy, fw, fh) = rects
        .iter()
        .find(|(l, _, _, _, _)| l == target)
        .map(|(_, x, y, w, h)| (*x, *y, *w, *h))?;
    let fcx = fx + fw / 2.;
    let fcy = fy + fh / 2.;
    let mut best: Option<(L, f32, f32)> = None;
    for (l, cx, cy, cw, ch) in rects {
        if &l == target {
            continue;
        }
        let ccx = cx + cw / 2.;
        let ccy = cy + ch / 2.;
        let in_direction = match direction {
            PaneDirection::Left => ccx < fcx,
            PaneDirection::Right => ccx > fcx,
            PaneDirection::Up => ccy < fcy,
            PaneDirection::Down => ccy > fcy,
        };
        if !in_direction {
            continue;
        }
        let overlap = match direction {
            PaneDirection::Left | PaneDirection::Right => (fy + fh).min(cy + ch) - fy.max(cy),
            PaneDirection::Up | PaneDirection::Down => (fx + fw).min(cx + cw) - fx.max(cx),
        };
        // A pane beside the focused one with no shared span is
        // diagonal, not a neighbour in this direction.
        if overlap <= 0. {
            continue;
        }
        let overlap = overlap
            / match direction {
                PaneDirection::Left | PaneDirection::Right => fh.min(ch),
                PaneDirection::Up | PaneDirection::Down => fw.min(cw),
            };
        let distance = match direction {
            PaneDirection::Left => fcx - ccx,
            PaneDirection::Right => ccx - fcx,
            PaneDirection::Up => fcy - ccy,
            PaneDirection::Down => ccy - fcy,
        };
        // Overlaps are normalized ratios: differences below EPSILON are
        // float noise, so such ties fall to distance and then to reading
        // order (the first candidate seen is kept).
        const EPSILON: f32 = 1e-4;
        let better = best.as_ref().is_none_or(|(_, best_overlap, best_dist)| {
            overlap > *best_overlap + EPSILON
                || ((overlap - *best_overlap).abs() <= EPSILON && distance < *best_dist - EPSILON)
        });
        if better {
            best = Some((l, overlap, distance));
        }
    }
    best.map(|(l, _, _)| l)
}

impl<L: Clone + PartialEq> PaneTree<L> {
    /// Leaves in reading order (left to right, top to bottom).
    pub fn leaves(&self) -> Vec<L> {
        let mut out = Vec::new();
        self.collect(&mut out);
        out
    }

    fn collect(&self, out: &mut Vec<L>) {
        match self {
            PaneTree::Leaf(l) => out.push(l.clone()),
            PaneTree::Split { first, second, .. } => {
                first.collect(out);
                second.collect(out);
            }
        }
    }

    /// Change every leaf in place, in reading order.
    pub fn for_each_leaf_mut(&mut self, f: &mut impl FnMut(&mut L)) {
        match self {
            PaneTree::Leaf(l) => f(l),
            PaneTree::Split { first, second, .. } => {
                first.for_each_leaf_mut(f);
                second.for_each_leaf_mut(f);
            }
        }
    }

    pub fn contains(&self, target: &L) -> bool {
        match self {
            PaneTree::Leaf(l) => l == target,
            PaneTree::Split { first, second, .. } => {
                first.contains(target) || second.contains(target)
            }
        }
    }

    /// Put `new` beside `target` (after it), halving its space. `false` when
    /// `target` is not in the tree.
    pub fn split(&mut self, target: &L, new: L, axis: SplitAxis) -> bool {
        self.insert(target, new, axis, false)
    }

    /// Put `new` beside `target`, halving its space: before it (left or
    /// above) or after it (right or below). `false` when `target` is not in
    /// the tree.
    pub fn insert(&mut self, target: &L, new: L, axis: SplitAxis, before: bool) -> bool {
        match self {
            PaneTree::Leaf(l) if l == target => {
                let (first, second) = if before {
                    (new, l.clone())
                } else {
                    (l.clone(), new)
                };
                *self = PaneTree::Split {
                    axis,
                    ratio: 0.5,
                    first: Box::new(PaneTree::Leaf(first)),
                    second: Box::new(PaneTree::Leaf(second)),
                };
                true
            }
            PaneTree::Leaf(_) => false,
            PaneTree::Split { first, second, .. } => {
                if first.contains(target) {
                    first.insert(target, new, axis, before)
                } else {
                    second.insert(target, new, axis, before)
                }
            }
        }
    }

    /// Move `moving` next to `target` (dragging a pane onto another pane's
    /// edge): it leaves its place, whose sibling takes the room, and splits
    /// `target`. Unchanged when either is missing or they are the same.
    pub fn moved(self, moving: &L, target: &L, axis: SplitAxis, before: bool) -> Self {
        if moving == target || !self.contains(moving) || !self.contains(target) {
            return self;
        }
        let Some(mut rest) = self.clone().without(moving) else {
            return self;
        };
        if rest.insert(target, moving.clone(), axis, before) {
            rest
        } else {
            self
        }
    }

    /// The tree without `target`; its sibling takes the split's place.
    /// `None` when nothing is left.
    pub fn without(self, target: &L) -> Option<Self> {
        self.filter_map(&mut |l| (l != target).then(|| l.clone()))
    }

    /// Map every leaf, dropping those `f` rejects and collapsing the splits
    /// they leave with one child.
    pub fn filter_map<M>(&self, f: &mut impl FnMut(&L) -> Option<M>) -> Option<PaneTree<M>> {
        match self {
            PaneTree::Leaf(l) => f(l).map(PaneTree::Leaf),
            PaneTree::Split {
                axis,
                ratio,
                first,
                second,
            } => match (first.filter_map(f), second.filter_map(f)) {
                (Some(a), Some(b)) => Some(PaneTree::Split {
                    axis: *axis,
                    ratio: *ratio,
                    first: Box::new(a),
                    second: Box::new(b),
                }),
                (Some(only), None) | (None, Some(only)) => Some(only),
                (None, None) => None,
            },
        }
    }

    /// The leaf after (or before) `current`, wrapping around.
    pub fn cycle(&self, current: &L, forward: bool) -> Option<L> {
        let leaves = self.leaves();
        let len = leaves.len();
        let index = leaves.iter().position(|l| l == current)?;
        let next = if forward {
            (index + 1) % len
        } else {
            (index + len - 1) % len
        };
        leaves.into_iter().nth(next)
    }

    /// Where focus goes once `closing` is gone: the pane before it, or the
    /// one after when it was first.
    pub fn focus_after_close(&self, closing: &L) -> Option<L> {
        let leaves = self.leaves();
        let index = leaves.iter().position(|l| l == closing)?;
        let rest: Vec<L> = leaves.into_iter().filter(|l| l != closing).collect();
        if rest.is_empty() {
            return None;
        }
        rest.into_iter().nth(index.saturating_sub(1))
    }

    /// Exchange two leaves (dragging a pane onto another).
    pub fn swap(&mut self, a: &L, b: &L) {
        match self {
            PaneTree::Leaf(l) => {
                if l == a {
                    *l = b.clone();
                } else if l == b {
                    *l = a.clone();
                }
            }
            PaneTree::Split { first, second, .. } => {
                first.swap(a, b);
                second.swap(a, b);
            }
        }
    }

    /// Set the ratio of the split at `path` (`false` = first child, `true` =
    /// second, from the root), clamped so neither side vanishes.
    pub fn set_ratio(&mut self, path: &[bool], value: f32) -> bool {
        match (self, path.split_first()) {
            (PaneTree::Split { ratio, .. }, None) => {
                *ratio = value.clamp(MIN_RATIO, 1.0 - MIN_RATIO);
                true
            }
            (PaneTree::Split { first, second, .. }, Some((side, rest))) => {
                if *side {
                    second.set_ratio(rest, value)
                } else {
                    first.set_ratio(rest, value)
                }
            }
            (PaneTree::Leaf(_), _) => false,
        }
    }

    /// Every leaf's rectangle when the tree fills `x,y,w,h`. Coordinates are
    /// window pixels: x grows right, y grows down.
    pub fn leaf_rects(
        &self,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        out: &mut Vec<(L, f32, f32, f32, f32)>,
    ) {
        match self {
            PaneTree::Leaf(l) => out.push((l.clone(), x, y, w, h)),
            PaneTree::Split {
                axis,
                ratio,
                first,
                second,
            } => {
                if *axis == SplitAxis::Horizontal {
                    let inner = w - DIVIDER;
                    let first_w = inner * ratio;
                    let second_w = inner * (1. - ratio);
                    first.leaf_rects(x, y, first_w, h, out);
                    second.leaf_rects(x + first_w + DIVIDER, y, second_w, h, out);
                } else {
                    let inner = h - DIVIDER;
                    let first_h = inner * ratio;
                    let second_h = inner * (1. - ratio);
                    first.leaf_rects(x, y, w, first_h, out);
                    second.leaf_rects(x, y + first_h + DIVIDER, w, second_h, out);
                }
            }
        }
    }

    /// The rectangle of the node at `path` (empty = this node) when the
    /// tree fills `x,y,w,h`. Mirrors [`Self::leaf_rects`], stopping at the
    /// node instead of descending to its leaves.
    fn rect_at(&self, path: &[bool], x: f32, y: f32, w: f32, h: f32) -> (f32, f32, f32, f32) {
        match (self, path.split_first()) {
            (_, None) | (PaneTree::Leaf(_), Some(_)) => (x, y, w, h),
            (
                PaneTree::Split {
                    axis,
                    ratio,
                    first,
                    second,
                },
                Some((side, rest)),
            ) => {
                if *axis == SplitAxis::Horizontal {
                    let inner = w - DIVIDER;
                    let first_w = inner * ratio;
                    let second_w = inner * (1. - ratio);
                    if *side {
                        second.rect_at(rest, x + first_w + DIVIDER, y, second_w, h)
                    } else {
                        first.rect_at(rest, x, y, first_w, h)
                    }
                } else {
                    let inner = h - DIVIDER;
                    let first_h = inner * ratio;
                    let second_h = inner * (1. - ratio);
                    if *side {
                        second.rect_at(rest, x, y + first_h + DIVIDER, w, second_h)
                    } else {
                        first.rect_at(rest, x, y, w, first_h)
                    }
                }
            }
        }
    }

    /// The pane spatially adjacent to `target` in `direction`: the candidate
    /// whose center lies in that direction and whose perpendicular overlap
    /// with `target` is largest; ties favour the nearest along the primary
    /// axis, then reading order. `w` and `h` are the full size the tree
    /// fills, in pixels. `None` at the edge or when `target` is missing.
    pub fn neighbour(&self, target: &L, direction: PaneDirection, w: f32, h: f32) -> Option<L> {
        let mut rects = Vec::new();
        self.leaf_rects(0., 0., w, h, &mut rects);
        spatial_neighbour(rects, target, direction)
    }

    /// Move the border of `target` nearest to `direction`, like tmux's
    /// `resize-pane`: the border on that side moves outward (growing
    /// `target`) when it exists, otherwise the border on the opposite side
    /// moves in `direction` (shrinking `target`). `min_px` keeps both sides
    /// of the changed split at least that many pixels when the split has
    /// room for that. `w`×`h` is the full size the tree fills. `true` when
    /// a border on the relevant axis exists.
    pub fn resize_toward(
        &mut self,
        target: &L,
        direction: PaneDirection,
        step: f32,
        min_px: f32,
        w: f32,
        h: f32,
    ) -> bool {
        let path = self.path_to(target);
        let sign = match direction {
            PaneDirection::Left | PaneDirection::Up => -step,
            PaneDirection::Right | PaneDirection::Down => step,
        };
        // Prefer the border on the `direction` side (moving it outward grows
        // the pane); fall back to the opposite side (moving it in
        // `direction` shrinks the pane).
        for far_side in [true, false] {
            for depth in (0..path.len()).rev() {
                let prefix = &path[..depth];
                let side = path[depth];
                let Some(axis) = self.axis_at(prefix) else {
                    continue;
                };
                let axis_matches = match direction {
                    PaneDirection::Left | PaneDirection::Right => axis == SplitAxis::Horizontal,
                    PaneDirection::Up | PaneDirection::Down => axis == SplitAxis::Vertical,
                };
                let on_far_side = match direction {
                    PaneDirection::Left | PaneDirection::Up => side,
                    PaneDirection::Right | PaneDirection::Down => !side,
                };
                if !axis_matches || on_far_side != far_side {
                    continue;
                }
                let Some(ratio) = self.ratio_at(prefix) else {
                    continue;
                };
                let (_, _, split_w, split_h) = self.rect_at(prefix, 0., 0., w, h);
                let total = match axis {
                    SplitAxis::Horizontal => split_w - DIVIDER,
                    SplitAxis::Vertical => split_h - DIVIDER,
                };
                let bound = min_px / total.max(1.);
                let new_ratio = ratio + sign;
                let new_ratio = if bound <= 0.5 {
                    new_ratio.clamp(bound, 1. - bound)
                } else {
                    new_ratio
                };
                self.set_ratio(prefix, new_ratio);
                return true;
            }
        }
        false
    }

    fn axis_at(&self, path: &[bool]) -> Option<SplitAxis> {
        match (self, path.split_first()) {
            (PaneTree::Split { axis, .. }, None) => Some(*axis),
            (PaneTree::Split { first, second, .. }, Some((side, rest))) => {
                if *side {
                    second.axis_at(rest)
                } else {
                    first.axis_at(rest)
                }
            }
            (PaneTree::Leaf(_), _) => None,
        }
    }

    fn ratio_at(&self, path: &[bool]) -> Option<f32> {
        match (self, path.split_first()) {
            (PaneTree::Split { ratio, .. }, None) => Some(*ratio),
            (PaneTree::Split { first, second, .. }, Some((side, rest))) => {
                if *side {
                    second.ratio_at(rest)
                } else {
                    first.ratio_at(rest)
                }
            }
            (PaneTree::Leaf(_), _) => None,
        }
    }

    /// Path from the root to `target`: `false` for the first child, `true`
    /// for the second, one entry per split on the way to the leaf.
    fn path_to(&self, target: &L) -> Vec<bool> {
        let mut path = Vec::new();
        self.path_to_inner(target, &mut path);
        path
    }

    fn path_to_inner(&self, target: &L, path: &mut Vec<bool>) -> bool {
        match self {
            PaneTree::Leaf(l) => l == target,
            PaneTree::Split { first, second, .. } => {
                path.push(false);
                if first.path_to_inner(target, path) {
                    return true;
                }
                path.pop();
                path.push(true);
                if second.path_to_inner(target, path) {
                    return true;
                }
                path.pop();
                false
            }
        }
    }

    pub fn len(&self) -> usize {
        match self {
            PaneTree::Leaf(_) => 1,
            PaneTree::Split { first, second, .. } => first.len() + second.len(),
        }
    }

    /// The `n`th leaf in reading order.
    pub fn leaf(&self, n: usize) -> Option<&L> {
        fn walk<'a, L>(tree: &'a PaneTree<L>, n: &mut usize) -> Option<&'a L> {
            match tree {
                PaneTree::Leaf(l) if *n == 0 => Some(l),
                PaneTree::Leaf(_) => {
                    *n -= 1;
                    None
                }
                PaneTree::Split { first, second, .. } => walk(first, n).or_else(|| walk(second, n)),
            }
        }
        walk(self, &mut { n })
    }
}

#[cfg(test)]
mod tests {
    use super::{PaneTree, SplitAxis};

    fn leaf(id: usize) -> PaneTree<usize> {
        PaneTree::Leaf(id)
    }

    #[test]
    fn insert_goes_before_or_after_the_target() {
        let mut tree = leaf(1);
        assert!(tree.insert(&1, 2, SplitAxis::Horizontal, true));
        assert_eq!(tree.leaves(), vec![2, 1]);
        assert!(tree.insert(&1, 3, SplitAxis::Vertical, false));
        assert_eq!(tree.leaves(), vec![2, 1, 3]);
        assert!(!tree.insert(&9, 4, SplitAxis::Vertical, true));
    }

    #[test]
    fn leaf_counts_in_reading_order() {
        // [1 | [3 / 2]]
        let mut tree = leaf(1);
        tree.split(&1, 2, SplitAxis::Horizontal);
        tree.insert(&2, 3, SplitAxis::Vertical, true);
        assert_eq!(tree.leaf(0), Some(&1));
        assert_eq!(tree.leaf(1), Some(&3));
        assert_eq!(tree.leaf(2), Some(&2));
        assert_eq!(tree.leaf(3), None);
    }

    #[test]
    fn moving_a_pane_collapses_its_old_place_and_splits_the_target() {
        // [1 | [2 / 3]]: move 1 below 3.
        let mut tree = leaf(1);
        tree.split(&1, 2, SplitAxis::Horizontal);
        tree.split(&2, 3, SplitAxis::Vertical);
        let moved = tree.clone().moved(&1, &3, SplitAxis::Vertical, false);
        assert_eq!(moved.leaves(), vec![2, 3, 1]);
        assert_eq!(moved.len(), 3);
        // 1 left its column: 2 is now on top, with 3 and 1 stacked under it.
        match &moved {
            PaneTree::Split {
                axis: SplitAxis::Vertical,
                first,
                second,
                ..
            } => {
                assert_eq!(**first, leaf(2));
                assert_eq!(second.leaves(), vec![3, 1]);
            }
            other => panic!("unexpected shape: {other:?}"),
        }
        // Onto itself, or a pane that isn't there: nothing changes.
        assert_eq!(
            tree.clone().moved(&2, &2, SplitAxis::Horizontal, true),
            tree
        );
        assert_eq!(
            tree.clone().moved(&9, &2, SplitAxis::Horizontal, true),
            tree
        );
        // The last two panes can trade sides.
        let mut pair = leaf(1);
        pair.split(&1, 2, SplitAxis::Horizontal);
        assert_eq!(
            pair.moved(&1, &2, SplitAxis::Horizontal, false).leaves(),
            vec![2, 1]
        );
    }
    #[test]
    fn split_nests_beside_the_target() {
        let mut tree = leaf(1);
        assert!(tree.split(&1, 2, SplitAxis::Horizontal));
        assert!(tree.split(&1, 3, SplitAxis::Vertical));
        assert_eq!(tree.leaves(), vec![1, 3, 2]);
        assert!(!tree.split(&9, 4, SplitAxis::Vertical));
        match &tree {
            PaneTree::Split { axis, first, .. } => {
                assert_eq!(*axis, SplitAxis::Horizontal);
                assert!(matches!(
                    **first,
                    PaneTree::Split {
                        axis: SplitAxis::Vertical,
                        ..
                    }
                ));
            }
            PaneTree::Leaf(_) => panic!("expected a split"),
        }
    }

    #[test]
    fn close_collapses_the_parent_split() {
        let mut tree = leaf(1);
        tree.split(&1, 2, SplitAxis::Horizontal);
        tree.split(&2, 3, SplitAxis::Vertical);
        let tree = tree.without(&2).unwrap();
        assert_eq!(tree.leaves(), vec![1, 3]);
        // The vertical split had one child left, so it is gone.
        match &tree {
            PaneTree::Split { axis, second, .. } => {
                assert_eq!(*axis, SplitAxis::Horizontal);
                assert_eq!(**second, leaf(3));
            }
            PaneTree::Leaf(_) => panic!("expected a split"),
        }
        let tree = tree.without(&1).unwrap();
        assert_eq!(tree, leaf(3));
        assert_eq!(tree.without(&3), None);
    }

    #[test]
    fn focus_cycles_in_reading_order() {
        let mut tree = leaf(1);
        tree.split(&1, 2, SplitAxis::Horizontal);
        tree.split(&1, 3, SplitAxis::Vertical);
        assert_eq!(tree.cycle(&1, true), Some(3));
        assert_eq!(tree.cycle(&3, true), Some(2));
        assert_eq!(tree.cycle(&2, true), Some(1));
        assert_eq!(tree.cycle(&1, false), Some(2));
        assert_eq!(tree.cycle(&7, true), None);
        assert_eq!(tree.focus_after_close(&1), Some(3));
        assert_eq!(tree.focus_after_close(&3), Some(1));
        assert_eq!(tree.focus_after_close(&2), Some(3));
        assert_eq!(leaf(1).focus_after_close(&1), None);
    }

    #[test]
    fn ratios_follow_paths_and_clamp() {
        let mut tree = leaf(1);
        tree.split(&1, 2, SplitAxis::Horizontal);
        tree.split(&2, 3, SplitAxis::Vertical);
        assert!(tree.set_ratio(&[], 0.3));
        assert!(tree.set_ratio(&[true], 0.99));
        assert!(!tree.set_ratio(&[false], 0.5));
        let PaneTree::Split { ratio, second, .. } = &tree else {
            panic!("expected a split")
        };
        assert_eq!(*ratio, 0.3);
        let PaneTree::Split { ratio, .. } = &**second else {
            panic!("expected a split")
        };
        assert_eq!(*ratio, 0.9);
    }

    #[test]
    fn swap_and_filter_map_keep_the_shape() {
        let mut tree = leaf(1);
        tree.split(&1, 2, SplitAxis::Horizontal);
        tree.swap(&1, &2);
        assert_eq!(tree.leaves(), vec![2, 1]);
        let mapped = tree.filter_map(&mut |l| (*l != 2).then(|| l * 10)).unwrap();
        assert_eq!(mapped, leaf(10));
        assert_eq!(tree.len(), 2);
    }

    use super::PaneDirection;

    fn h(a: usize, b: usize) -> PaneTree<usize> {
        let mut tree = leaf(a);
        tree.split(&a, b, SplitAxis::Horizontal);
        tree
    }

    fn v(a: usize, b: usize) -> PaneTree<usize> {
        let mut tree = leaf(a);
        tree.split(&a, b, SplitAxis::Vertical);
        tree
    }

    const SIZE: f32 = 1000.;

    #[test]
    fn neighbour_picks_the_overlapping_pane_in_direction() {
        // [1 | 2]: 1 left, 2 right.
        let tree = h(1, 2);
        assert_eq!(
            tree.neighbour(&1, PaneDirection::Right, SIZE, SIZE),
            Some(2)
        );
        assert_eq!(tree.neighbour(&2, PaneDirection::Left, SIZE, SIZE), Some(1));
        assert_eq!(tree.neighbour(&1, PaneDirection::Left, SIZE, SIZE), None);
        assert_eq!(tree.neighbour(&2, PaneDirection::Right, SIZE, SIZE), None);
    }

    #[test]
    fn neighbour_finds_pane_above_or_below() {
        // [1 / 2]: 1 top, 2 bottom.
        let tree = v(1, 2);
        assert_eq!(tree.neighbour(&1, PaneDirection::Down, SIZE, SIZE), Some(2));
        assert_eq!(tree.neighbour(&2, PaneDirection::Up, SIZE, SIZE), Some(1));
        assert_eq!(tree.neighbour(&1, PaneDirection::Up, SIZE, SIZE), None);
    }

    #[test]
    fn nested_splits_pick_best_perpendicular_overlap() {
        // [[1 | 2] / [3 | 4]]: two rows of two columns, sized in pixels so
        // the 6 px divider leaves positive pane widths.
        let tree = PaneTree::Split {
            axis: SplitAxis::Vertical,
            ratio: 0.5,
            first: Box::new(h(1, 2)),
            second: Box::new(h(3, 4)),
        };
        assert_eq!(
            tree.neighbour(&1, PaneDirection::Right, SIZE, SIZE),
            Some(2)
        );
        assert_eq!(tree.neighbour(&1, PaneDirection::Down, SIZE, SIZE), Some(3));
        assert_eq!(tree.neighbour(&2, PaneDirection::Down, SIZE, SIZE), Some(4));
        assert_eq!(
            tree.neighbour(&3, PaneDirection::Right, SIZE, SIZE),
            Some(4)
        );
        assert_eq!(tree.neighbour(&4, PaneDirection::Left, SIZE, SIZE), Some(3));
    }

    #[test]
    fn neighbour_uneven_ratios_and_tie() {
        // [1 | [2 / 3]]: both 2 and 3 are fully beside 1, so they tie on
        // overlap whatever the ratios; reading order (2) must always win.
        for outer in [0.3, 0.37, 0.5, 0.63, 0.7] {
            for inner in [0.3, 0.37, 0.5, 0.63, 0.7] {
                let mut tree = h(1, 2);
                tree.split(&2, 3, SplitAxis::Vertical);
                tree.set_ratio(&[], outer);
                tree.set_ratio(&[true], inner);
                assert_eq!(
                    tree.neighbour(&1, PaneDirection::Right, SIZE, SIZE),
                    Some(2),
                    "outer {outer} inner {inner}"
                );
                assert_eq!(tree.neighbour(&3, PaneDirection::Left, SIZE, SIZE), Some(1));
            }
        }
    }

    #[test]
    fn neighbour_skips_panes_with_no_overlap() {
        // [1 | [2 / 3]]: 1 is tall on the left, 2 and 3 are stacked on the
        // right. Nothing is above or below 1, so up and down stay put
        // instead of jumping diagonally to the right column.
        let mut tree = h(1, 2);
        tree.split(&2, 3, SplitAxis::Vertical);
        assert_eq!(tree.neighbour(&1, PaneDirection::Up, SIZE, SIZE), None);
        assert_eq!(tree.neighbour(&1, PaneDirection::Down, SIZE, SIZE), None);
        assert_eq!(tree.neighbour(&2, PaneDirection::Down, SIZE, SIZE), Some(3));
        assert_eq!(tree.neighbour(&3, PaneDirection::Up, SIZE, SIZE), Some(2));
        assert_eq!(tree.neighbour(&3, PaneDirection::Left, SIZE, SIZE), Some(1));
    }

    #[test]
    fn neighbour_single_pane_none() {
        let tree = leaf(1);
        for d in [
            PaneDirection::Left,
            PaneDirection::Right,
            PaneDirection::Up,
            PaneDirection::Down,
        ] {
            assert_eq!(tree.neighbour(&1, d, SIZE, SIZE), None);
        }
    }

    #[test]
    fn resize_moves_the_nearest_border_in_direction() {
        // [1 | 2]. Resize right on 1 moves its right border right (grows 1).
        let mut tree = h(1, 2);
        assert!(tree.resize_toward(&1, PaneDirection::Right, 0.05, 320., SIZE, SIZE));
        let PaneTree::Split { ratio, .. } = &tree else {
            panic!("expected a split")
        };
        assert!((*ratio - 0.55).abs() < 0.001);

        // Resize left on 2 moves its left border left (grows 2).
        let mut tree = h(1, 2);
        assert!(tree.resize_toward(&2, PaneDirection::Left, 0.05, 320., SIZE, SIZE));
        let PaneTree::Split { ratio, .. } = &tree else {
            panic!("expected a split")
        };
        assert!((*ratio - 0.45).abs() < 0.001);
    }

    #[test]
    fn resize_shrinks_a_pane_against_the_left_edge() {
        // [1 | 2]: pane 1 has no left border, so Resize left moves its right
        // border left and shrinks it.
        let mut tree = h(1, 2);
        assert!(tree.resize_toward(&1, PaneDirection::Left, 0.05, 320., SIZE, SIZE));
        let PaneTree::Split { ratio, .. } = &tree else {
            panic!("expected a split")
        };
        assert!((*ratio - 0.45).abs() < 0.001);
    }

    #[test]
    fn resize_grows_the_middle_pane_left() {
        // [1 | [2 | 3]]: pane 2's left border is the outer divider; Resize
        // left moves it left, growing pane 2 (and 3).
        let mut tree = h(1, 2);
        tree.split(&2, 3, SplitAxis::Horizontal);
        assert!(tree.resize_toward(&2, PaneDirection::Left, 0.05, 320., SIZE, SIZE));
        let PaneTree::Split { ratio, second, .. } = &tree else {
            panic!("expected a split")
        };
        assert!((*ratio - 0.45).abs() < 0.001);
        let PaneTree::Split { ratio: inner, .. } = &**second else {
            panic!("expected a nested split")
        };
        assert!((*inner - 0.5).abs() < 0.001);
    }

    #[test]
    fn resize_nested_uses_closest_divider() {
        // [1 | [2 / 3]]: growing 3 upward moves only the inner divider.
        let mut tree = h(1, 2);
        tree.split(&2, 3, SplitAxis::Vertical);
        assert!(tree.resize_toward(&3, PaneDirection::Up, 0.05, 200., SIZE, SIZE));
        let PaneTree::Split { ratio, second, .. } = &tree else {
            panic!("expected a split")
        };
        assert_eq!(*ratio, 0.5);
        let PaneTree::Split { ratio: inner, .. } = &**second else {
            panic!("expected a nested split")
        };
        assert!((*inner - 0.45).abs() < 0.001);
    }

    /// The smallest split with room for both minimums leaves each exactly its own.
    #[test]
    fn resize_keeps_both_minimums_when_they_fill_the_split() {
        let mut tree = h(1, 2);
        let third = 0.5 - 1. / 3.;
        assert!(tree.resize_toward(&2, PaneDirection::Left, third, 320., 646., SIZE));
        let PaneTree::Split { ratio, .. } = &tree else {
            panic!("expected a split")
        };
        assert!((*ratio - 0.5).abs() < 0.001, "{ratio}");
    }

    #[test]
    fn resize_never_takes_a_side_below_the_minimum() {
        // [1 | 2] in a ~1000 px tree: with a 320 px minimum the first pane
        // stops at 320 px, not the MIN_RATIO floor (0.1 = ~100 px).
        let mut tree = h(1, 2);
        assert!(tree.resize_toward(&2, PaneDirection::Left, 1.0, 320., SIZE, SIZE));
        let PaneTree::Split { ratio, .. } = &tree else {
            panic!("expected a split")
        };
        let expected = 320. / (SIZE - 6.);
        assert!((*ratio - expected).abs() < 0.001);
        let first_w = (SIZE - 6.) * ratio;
        let second_w = (SIZE - 6.) * (1. - ratio);
        assert!(first_w + 0.001 >= 320.);
        assert!(second_w + 0.001 >= 320.);

        // The vertical minimum works the same way.
        let mut tree = v(1, 2);
        assert!(tree.resize_toward(&2, PaneDirection::Up, 1.0, 200., SIZE, SIZE));
        let PaneTree::Split { ratio, .. } = &tree else {
            panic!("expected a split")
        };
        let expected = 200. / (SIZE - 6.);
        assert!((*ratio - expected).abs() < 0.001);
    }

    #[test]
    fn resize_is_a_no_op_without_a_border_on_that_axis() {
        // [1 | 2] has no vertical divider, so up/down do nothing.
        let mut tree = h(1, 2);
        assert!(!tree.resize_toward(&1, PaneDirection::Up, 0.05, 200., SIZE, SIZE));
        assert!(!tree.resize_toward(&2, PaneDirection::Down, 0.05, 200., SIZE, SIZE));
        // A single pane has no dividers at all.
        let mut tree = leaf(1);
        for d in [
            PaneDirection::Left,
            PaneDirection::Right,
            PaneDirection::Up,
            PaneDirection::Down,
        ] {
            assert!(!tree.resize_toward(&1, d, 0.05, 320., SIZE, SIZE));
        }
    }

    #[test]
    fn cycle_next_and_prev_still_wrap() {
        let mut tree = leaf(1);
        tree.split(&1, 2, SplitAxis::Horizontal);
        tree.split(&2, 3, SplitAxis::Vertical);
        // [1 | [2 / 3]]: reading order is 1, 2, 3.
        assert_eq!(tree.cycle(&1, true), Some(2));
        assert_eq!(tree.cycle(&2, true), Some(3));
        assert_eq!(tree.cycle(&3, true), Some(1));
        assert_eq!(tree.cycle(&1, false), Some(3));
    }
}
