//! Where tiles sit and how the arrow keys move between them. A section's
//! tiles share its width, so a row of two lines up over a row of four.

/// Tiles side by side at most.
pub const COLUMNS: usize = 4;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Dir {
    Left,
    Right,
    Up,
    Down,
}

/// The rows `sections` makes (one entry per tile, the section it is in):
/// how many tiles each holds. A new section starts a new row.
pub fn rows<S: PartialEq>(sections: &[S]) -> Vec<usize> {
    let mut out: Vec<usize> = vec![];
    for (i, s) in sections.iter().enumerate() {
        match out.last_mut() {
            Some(n) if *n < COLUMNS && sections[i - 1] == *s => *n += 1,
            _ => out.push(1),
        }
    }
    out
}

/// The tile an arrow goes to from `at`. Left and Right read on into the next
/// row; Up and Down go to the tile over or under the middle of this one. At
/// an edge it stays.
pub fn step(rows: &[usize], at: usize, dir: Dir) -> usize {
    let total: usize = rows.iter().sum();
    let mut start = 0;
    let mut row = 0;
    while row < rows.len() && at >= start + rows[row] {
        start += rows[row];
        row += 1;
    }
    if row == rows.len() {
        return total.saturating_sub(1);
    }
    let over = |n: usize| ((2 * (at - start) + 1) * n) / (2 * rows[row]);
    match dir {
        Dir::Left => at.saturating_sub(1),
        Dir::Right => (at + 1).min(total - 1),
        Dir::Up if row > 0 => start - rows[row - 1] + over(rows[row - 1]),
        Dir::Down if row + 1 < rows.len() => start + rows[row] + over(rows[row + 1]),
        Dir::Up | Dir::Down => at,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_section_starts_a_row_and_a_long_one_wraps() {
        assert_eq!(rows(&["a", "a", "a", "a", "b", "b", "b", "b"]), [4, 4]);
        assert_eq!(rows(&["a", "a", "b", "b", "b", "b"]), [2, 4]);
        assert_eq!(rows(&["a"; 6]), [4, 2]);
        assert!(rows::<&str>(&[]).is_empty());
    }

    #[test]
    fn arrows_on_an_even_grid() {
        let r = [4, 4];
        assert_eq!(step(&r, 6, Dir::Up), 2);
        assert_eq!(step(&r, 2, Dir::Down), 6);
        assert_eq!(step(&r, 3, Dir::Right), 4);
        assert_eq!(step(&r, 4, Dir::Left), 3);
    }

    #[test]
    fn arrows_stay_at_the_edges() {
        let r = [4, 4];
        assert_eq!(step(&r, 0, Dir::Left), 0);
        assert_eq!(step(&r, 1, Dir::Up), 1);
        assert_eq!(step(&r, 7, Dir::Right), 7);
        assert_eq!(step(&r, 5, Dir::Down), 5);
        assert_eq!(step(&[], 0, Dir::Down), 0);
    }

    #[test]
    fn two_wide_tiles_over_four() {
        let r = [2, 4];
        assert_eq!(step(&r, 0, Dir::Down), 3);
        assert_eq!(step(&r, 1, Dir::Down), 5);
        assert_eq!(step(&r, 2, Dir::Up), 0);
        assert_eq!(step(&r, 3, Dir::Up), 0);
        assert_eq!(step(&r, 4, Dir::Up), 1);
        assert_eq!(step(&r, 5, Dir::Up), 1);
    }
}
