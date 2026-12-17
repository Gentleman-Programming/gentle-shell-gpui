//! Configuration › Appearance's miniatures: how many columns each grid of
//! choices gets in the width the page has, and when the miniatures yield to
//! the plain segmented control. Widths are px at 100 % interface size (the
//! caller divides a measured width by the zoom), so the same thresholds
//! hold at every interface size.

/// The space between two tiles of a grid (`gap_2`).
pub const GAP: f32 = 8.;

/// How an Appearance page shows its choices, from the measured width of a
/// settings card's content.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fit {
    /// Every grid at its preferred columns.
    Spacious,
    /// Fewer columns per grid; every miniature still at its readable size.
    Constrained,
    /// The miniatures yield: each choice is today's segmented control.
    Compact,
}

/// One grid of miniatures: its columns when there is room, the fewer it
/// falls back to, and the narrowest a tile stays readable.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Grid {
    pub preferred: usize,
    pub reduced: usize,
    pub min_tile: f32,
}

impl Grid {
    /// The five input styles: 5 per row, then 3. A tile keeps the composer's
    /// row (attach, two chips, send) on one line from 120 px.
    pub const INPUT: Grid = Grid {
        preferred: 5,
        reduced: 3,
        min_tile: 120.,
    };
    /// The eight task lists: 4 per row, then 2. A tile keeps the side panel
    /// beside the conversation from 148 px.
    pub const TASK_LIST: Grid = Grid {
        preferred: 4,
        reduced: 2,
        min_tile: 148.,
    };
    /// Two choices side by side (conversation width, tabs, navigator style):
    /// a window or pane miniature is readable from 160 px.
    pub const PAIR: Grid = Grid {
        preferred: 2,
        reduced: 2,
        min_tile: 160.,
    };
    /// The theme library: 4 per row, then 2. A tile keeps the theme's pane,
    /// its composer and its terminal colors readable from 136 px.
    pub const THEME: Grid = Grid {
        preferred: 4,
        reduced: 2,
        min_tile: 136.,
    };
    /// Four choices (a background's fit, the panel borders, the tool
    /// destinations): 4 per row, then 2; a framed miniature reads from 120 px.
    pub const QUAD: Grid = Grid {
        preferred: 4,
        reduced: 2,
        min_tile: 120.,
    };
    /// Every grid on the Workspace page.
    pub const WORKSPACE: [Grid; 3] = [Grid::INPUT, Grid::TASK_LIST, Grid::PAIR];
    /// Every grid on the Themes page (the library, the background's fit).
    pub const THEMES: [Grid; 2] = [Grid::THEME, Grid::QUAD];
    /// Every grid on the Visual effects page (the panel borders).
    pub const EFFECTS: [Grid; 1] = [Grid::QUAD];
    /// Every grid on the Tool placement page (the four destinations).
    pub const TOOLS: [Grid; 1] = [Grid::QUAD];

    /// The width `columns` readable tiles and their gaps take.
    pub fn width(self, columns: usize) -> f32 {
        columns as f32 * self.min_tile + columns.saturating_sub(1) as f32 * GAP
    }

    /// The columns this grid gets; `None` when the miniatures yield.
    pub fn columns(self, fit: Fit) -> Option<usize> {
        match fit {
            Fit::Spacious => Some(self.preferred),
            Fit::Constrained => Some(self.reduced),
            Fit::Compact => None,
        }
    }
}

/// The page's presentation for a card content `width`: the preferred
/// columns when every grid fits them, fewer columns when every grid fits
/// those, otherwise the segmented controls. A width not measured yet (0)
/// is compact.
pub fn fit(width: f32, grids: &[Grid]) -> Fit {
    let fits = |columns: fn(&Grid) -> usize| grids.iter().all(|g| g.width(columns(g)) <= width);
    if fits(|g| g.preferred) {
        Fit::Spacious
    } else if fits(|g| g.reduced) {
        Fit::Constrained
    } else {
        Fit::Compact
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_grid_needs_its_readable_tiles_and_the_gaps_between_them() {
        assert_eq!(Grid::INPUT.width(5), 5. * 120. + 4. * GAP);
        assert_eq!(Grid::INPUT.width(3), 3. * 120. + 2. * GAP);
        assert_eq!(Grid::TASK_LIST.width(4), 4. * 148. + 3. * GAP);
        assert_eq!(Grid::PAIR.width(2), 2. * 160. + GAP);
        assert_eq!(Grid::PAIR.width(1), 160.);
    }

    #[test]
    fn columns_reduce_before_the_miniatures_yield() {
        let page = Grid::WORKSPACE;
        // 5 × 120 + 4 gaps = 632 is the widest need (the input styles).
        assert_eq!(fit(632., &page), Fit::Spacious);
        assert_eq!(fit(631.9, &page), Fit::Constrained);
        // 3 × 120 + 2 gaps = 376 is the widest reduced need.
        assert_eq!(fit(376., &page), Fit::Constrained);
        assert_eq!(fit(375.9, &page), Fit::Compact);
        assert_eq!(fit(0., &page), Fit::Compact);
    }

    #[test]
    fn the_widest_configuration_at_100_percent_shows_every_column() {
        // 960 px panel − 220 px category list − 2 × 16 px page padding −
        // 2 × 20 px card padding − 2 × 1 px border.
        assert_eq!(fit(666., &Grid::WORKSPACE), Fit::Spacious);
    }

    #[test]
    fn the_other_pages_need_their_own_grids() {
        // A theme tile keeps its pane and composer readable from 136 px; four
        // choices (background fit, panel borders, tool destinations) from 120.
        assert_eq!(Grid::THEME.width(4), 4. * 136. + 3. * GAP);
        assert_eq!(Grid::THEME.width(2), 2. * 136. + GAP);
        assert_eq!(Grid::QUAD.width(4), 4. * 120. + 3. * GAP);
        assert_eq!(Grid::QUAD.width(2), 2. * 120. + GAP);
        for grid in [Grid::THEME, Grid::QUAD] {
            assert_eq!(grid.columns(Fit::Spacious), Some(4));
            assert_eq!(grid.columns(Fit::Constrained), Some(2));
            assert_eq!(grid.columns(Fit::Compact), None);
        }

        // Themes: the library is the widest need (568, then 280).
        assert_eq!(fit(568., &Grid::THEMES), Fit::Spacious);
        assert_eq!(fit(567.9, &Grid::THEMES), Fit::Constrained);
        assert_eq!(fit(280., &Grid::THEMES), Fit::Constrained);
        assert_eq!(fit(279.9, &Grid::THEMES), Fit::Compact);
        // Visual effects and Tool placement: four choices (504, then 248).
        for page in [Grid::EFFECTS, Grid::TOOLS] {
            assert_eq!(fit(504., &page), Fit::Spacious);
            assert_eq!(fit(503.9, &page), Fit::Constrained);
            assert_eq!(fit(248., &page), Fit::Constrained);
            assert_eq!(fit(247.9, &page), Fit::Compact);
        }
        // Every page shows every column in the widest Configuration.
        for page in [&Grid::THEMES[..], &Grid::EFFECTS, &Grid::TOOLS] {
            assert_eq!(fit(666., page), Fit::Spacious);
        }
    }

    #[test]
    fn each_presentation_gives_each_grid_its_columns() {
        assert_eq!(Grid::INPUT.columns(Fit::Spacious), Some(5));
        assert_eq!(Grid::INPUT.columns(Fit::Constrained), Some(3));
        assert_eq!(Grid::INPUT.columns(Fit::Compact), None);
        assert_eq!(Grid::TASK_LIST.columns(Fit::Spacious), Some(4));
        assert_eq!(Grid::TASK_LIST.columns(Fit::Constrained), Some(2));
        assert_eq!(Grid::TASK_LIST.columns(Fit::Compact), None);
        assert_eq!(Grid::PAIR.columns(Fit::Constrained), Some(2));
        assert_eq!(Grid::PAIR.columns(Fit::Compact), None);
    }

    #[test]
    fn widening_brings_the_miniatures_back_in_order() {
        let page = Grid::WORKSPACE;
        let seen: Vec<Fit> = [300., 400., 700., 400., 300.]
            .into_iter()
            .map(|width| fit(width, &page))
            .collect();
        assert_eq!(
            seen,
            [
                Fit::Compact,
                Fit::Constrained,
                Fit::Spacious,
                Fit::Constrained,
                Fit::Compact
            ]
        );
    }
}
