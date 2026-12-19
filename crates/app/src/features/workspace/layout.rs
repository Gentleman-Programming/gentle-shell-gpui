//! Pane size math: minimum pane sizes and split fits, the tiling direction
//! for a new pane, and where a dragged pane lands.

use pi_rpc::remote::pane::Direction;

use super::*;

/// Smallest useful pane; splits and divider drags stop here.
pub(super) const MIN_PANE_WIDTH: f32 = 320.;
pub(super) const MIN_PANE_HEIGHT: f32 = 200.;
/// Space a divider takes between two panes: one constant for drawing,
/// dragging and keyboard resize.
pub(super) use crate::shared::pane::DIVIDER;

/// Whether a `w`×`h` pane split along `axis` leaves both halves usable.
pub(super) fn fits_split(axis: SplitAxis, w: f32, h: f32) -> bool {
    match axis {
        SplitAxis::Horizontal => (w - DIVIDER) / 2. >= MIN_PANE_WIDTH,
        SplitAxis::Vertical => (h - DIVIDER) / 2. >= MIN_PANE_HEIGHT,
    }
}

/// Where a new pane goes when tiling (Hyprland's dwindle): split `w`×`h`
/// along its longer side, else the other one if only that fits. `None` when
/// neither half would be usable.
pub(super) fn tile_axis(w: f32, h: f32) -> Option<SplitAxis> {
    let (long, short) = if w >= h {
        (SplitAxis::Horizontal, SplitAxis::Vertical)
    } else {
        (SplitAxis::Vertical, SplitAxis::Horizontal)
    };
    [long, short]
        .into_iter()
        .find(|axis| fits_split(*axis, w, h))
}

/// How a pane an agent asked for splits a `w`×`h` pane (`size`, `None` when
/// unknown): along `direction` when the agent named one, else the side
/// tiling picks (beside when nothing fits or the size is unknown); and
/// whether both halves fit there, else the new pane gets a tab of its own
/// (as it does when a tab is what was asked).
pub(super) fn agent_split(
    direction: Option<Direction>,
    size: Option<(f32, f32)>,
) -> (SplitAxis, bool) {
    let axis = match direction {
        Some(Direction::Right) => SplitAxis::Horizontal,
        Some(Direction::Down) => SplitAxis::Vertical,
        Some(Direction::Tab) => return (SplitAxis::Horizontal, false),
        None => size
            .and_then(|(w, h)| tile_axis(w, h))
            .unwrap_or(SplitAxis::Horizontal),
    };
    (axis, size.is_none_or(|(w, h)| fits_split(axis, w, h)))
}

/// The side a split along `axis` puts the new pane on, as an agent reads it.
pub(super) fn direction_of(axis: SplitAxis) -> Direction {
    match axis {
        SplitAxis::Horizontal => Direction::Right,
        SplitAxis::Vertical => Direction::Down,
    }
}

/// Where a pane dragged over another one lands: near an edge it moves to
/// that side of the target, in the middle the two swap.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum DropZone {
    Left,
    Right,
    Top,
    Bottom,
    Center,
}

impl DropZone {
    /// The zone under the pointer at `x`, `y` (0..1 across the target pane).
    pub(super) fn at(x: f32, y: f32) -> Self {
        let (dx, dy) = (x - 0.5, y - 0.5);
        if dx.abs() < 0.2 && dy.abs() < 0.2 {
            DropZone::Center
        } else if dx.abs() >= dy.abs() {
            if dx < 0. {
                DropZone::Left
            } else {
                DropZone::Right
            }
        } else if dy < 0. {
            DropZone::Top
        } else {
            DropZone::Bottom
        }
    }

    /// The split that puts the dragged pane on this side (axis, before the
    /// target); `None` for the middle, which swaps.
    pub(super) fn placement(self) -> Option<(SplitAxis, bool)> {
        match self {
            DropZone::Left => Some((SplitAxis::Horizontal, true)),
            DropZone::Right => Some((SplitAxis::Horizontal, false)),
            DropZone::Top => Some((SplitAxis::Vertical, true)),
            DropZone::Bottom => Some((SplitAxis::Vertical, false)),
            DropZone::Center => None,
        }
    }
}

/// Put `subtree` beside leaf `target`, halving its room: before it (left or
/// above) or after it (a dragged tab's panes joining the shown tab).
/// `false` when `target` is not in `tree`.
pub(super) fn graft(
    tree: &mut PaneTree<PaneId>,
    target: &PaneId,
    subtree: PaneTree<PaneId>,
    axis: SplitAxis,
    before: bool,
) -> bool {
    match tree {
        PaneTree::Leaf(leaf) if leaf == target => {
            let leaf = PaneTree::Leaf(*leaf);
            let (first, second) = if before {
                (subtree, leaf)
            } else {
                (leaf, subtree)
            };
            *tree = PaneTree::Split {
                axis,
                ratio: 0.5,
                first: Box::new(first),
                second: Box::new(second),
            };
            true
        }
        PaneTree::Leaf(_) => false,
        PaneTree::Split { first, second, .. } => {
            if first.contains(target) {
                graft(first, target, subtree, axis, before)
            } else {
                graft(second, target, subtree, axis, before)
            }
        }
    }
}

/// Each leaf's size when `node` fills `w`×`h`: the sizes of
/// [`PaneTree::leaf_rects`], so dragging and keyboard resize measure alike.
pub(super) fn leaf_sizes(
    node: &PaneTree<PaneId>,
    w: f32,
    h: f32,
    out: &mut Vec<(PaneId, f32, f32)>,
) {
    let mut rects = Vec::new();
    node.leaf_rects(0., 0., w, h, &mut rects);
    out.extend(rects.into_iter().map(|(id, _, _, w, h)| (id, w, h)));
}

#[cfg(test)]
mod tests {
    use super::{Direction, DropZone, SplitAxis, agent_split, direction_of, tile_axis};

    #[test]
    fn an_agents_split_goes_where_it_asked_else_where_tiling_would() {
        use Direction::{Down, Right, Tab};
        use SplitAxis::{Horizontal, Vertical};
        let wide = Some((1200., 800.));
        let cases = [
            ((Some(Right), wide), (Horizontal, true)),
            ((Some(Down), wide), (Vertical, true)),
            // Asked for a side that doesn't fit: that side, in a tab of its own.
            ((Some(Right), Some((500., 800.))), (Horizontal, false)),
            ((Some(Down), Some((1200., 300.))), (Vertical, false)),
            // No side asked: the longer one while it fits, else the other.
            ((None, wide), (Horizontal, true)),
            ((None, Some((600., 800.))), (Vertical, true)),
            ((None, Some((640., 500.))), (Vertical, true)),
            // Neither fits: beside, in a tab of its own.
            ((None, Some((500., 300.))), (Horizontal, false)),
            // Size unknown: as asked, else beside.
            ((None, None), (Horizontal, true)),
            ((Some(Down), None), (Vertical, true)),
            // A tab asked for: a tab of its own, whatever the room.
            ((Some(Tab), wide), (Horizontal, false)),
        ];
        for ((direction, size), expected) in cases {
            assert_eq!(
                agent_split(direction, size),
                expected,
                "{direction:?} {size:?}"
            );
        }
        assert_eq!(direction_of(Horizontal), Right);
        assert_eq!(direction_of(Vertical), Down);
    }

    #[test]
    fn tiling_splits_the_longer_side_while_it_fits() {
        assert_eq!(tile_axis(1200., 800.), Some(SplitAxis::Horizontal));
        assert_eq!(tile_axis(600., 800.), Some(SplitAxis::Vertical));
        // Wide but too narrow to halve: stack instead.
        assert_eq!(tile_axis(640., 500.), Some(SplitAxis::Vertical));
        // Neither half would be usable.
        assert_eq!(tile_axis(500., 300.), None);
    }

    #[test]
    fn drop_zones_follow_the_nearest_edge_and_swap_in_the_middle() {
        assert_eq!(DropZone::at(0.5, 0.5), DropZone::Center);
        assert_eq!(DropZone::at(0.05, 0.5), DropZone::Left);
        assert_eq!(DropZone::at(0.95, 0.4), DropZone::Right);
        assert_eq!(DropZone::at(0.5, 0.1), DropZone::Top);
        assert_eq!(DropZone::at(0.6, 0.9), DropZone::Bottom);
        assert_eq!(
            DropZone::Left.placement(),
            Some((SplitAxis::Horizontal, true))
        );
        assert_eq!(
            DropZone::Bottom.placement(),
            Some((SplitAxis::Vertical, false))
        );
        assert_eq!(DropZone::Center.placement(), None);
    }
}
