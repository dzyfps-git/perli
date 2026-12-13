//! Tables as Word and LibreOffice keep them, with cells that span columns and rows.

/// How a Word cell joins the cells above and below it.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(super) enum Merge {
    #[default]
    None,
    /// The top of cells joined down: `<w:vMerge w:val="restart"/>`.
    Start,
    /// Joined to the cell above: `<w:vMerge/>`.
    Continue,
}

#[derive(Default)]
pub(super) struct Cell {
    pub html: String,
    /// Columns it spans, 1 or more.
    pub across: u32,
    /// Rows it spans as LibreOffice says it, 1 or more. Word says it with `merge` instead.
    pub down: u32,
    pub merge: Merge,
    /// A LibreOffice cell under one that spans over it: it doesn't show.
    pub covered: bool,
}

#[derive(Default)]
pub(super) struct Table {
    rows: Vec<Vec<Cell>>,
}

impl Table {
    pub fn row(&mut self) {
        self.rows.push(Vec::new());
    }

    pub fn cell(&mut self) {
        if self.rows.is_empty() {
            self.row();
        }
        if let Some(row) = self.rows.last_mut() {
            row.push(Cell { across: 1, down: 1, ..Cell::default() });
        }
    }

    /// The cell being read, where there is one.
    pub fn current(&mut self) -> Option<&mut Cell> {
        self.rows.last_mut()?.last_mut()
    }

    pub fn html(&self) -> String {
        // Rows each Word cell that starts a join spans, found by its column: each cell joined on
        // below it in the same column adds one, and hides.
        let mut down: Vec<Vec<u32>> = self.rows.iter().map(|row| row.iter().map(|cell| cell.down.max(1)).collect()).collect();
        let mut hidden: Vec<Vec<bool>> = self.rows.iter().map(|row| row.iter().map(|cell| cell.covered).collect()).collect();
        let mut open: std::collections::HashMap<u32, (usize, usize)> = std::collections::HashMap::new();
        for (r, row) in self.rows.iter().enumerate() {
            let mut column = 0u32;
            for (c, cell) in row.iter().enumerate() {
                match cell.merge {
                    Merge::Start => {
                        open.insert(column, (r, c));
                    }
                    Merge::Continue => {
                        if let Some(&(top_row, top_cell)) = open.get(&column) {
                            down[top_row][top_cell] += 1;
                            hidden[r][c] = true;
                        }
                    }
                    Merge::None => {
                        open.remove(&column);
                    }
                }
                column += cell.across.max(1);
            }
        }
        let mut html = String::from("<table class=\"office-table\">");
        for (r, row) in self.rows.iter().enumerate() {
            html.push_str("<tr>");
            for (c, cell) in row.iter().enumerate() {
                if hidden[r][c] {
                    continue;
                }
                html.push_str("<td");
                if cell.across > 1 {
                    html.push_str(&format!(" colspan=\"{}\"", cell.across));
                }
                if down[r][c] > 1 {
                    html.push_str(&format!(" rowspan=\"{}\"", down[r][c]));
                }
                html.push('>');
                html.push_str(&cell.html);
                html.push_str("</td>");
            }
            html.push_str("</tr>");
        }
        html.push_str("</table>");
        html
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cell(table: &mut Table, text: &str, across: u32, merge: Merge) {
        table.cell();
        let current = table.current().unwrap();
        current.html.push_str(text);
        current.across = across;
        current.merge = merge;
    }

    #[test]
    fn word_cells_join_across_and_down() {
        let mut table = Table::default();
        table.row();
        cell(&mut table, "Title", 2, Merge::None);
        cell(&mut table, "Side", 1, Merge::Start);
        table.row();
        cell(&mut table, "a", 1, Merge::None);
        cell(&mut table, "b", 1, Merge::None);
        cell(&mut table, "", 1, Merge::Continue);
        table.row();
        cell(&mut table, "c", 1, Merge::None);
        cell(&mut table, "d", 1, Merge::None);
        cell(&mut table, "e", 1, Merge::None);
        assert_eq!(
            table.html(),
            "<table class=\"office-table\"><tr><td colspan=\"2\">Title</td><td rowspan=\"2\">Side</td></tr><tr><td>a</td><td>b</td></tr><tr><td>c</td><td>d</td><td>e</td></tr></table>"
        );
    }

    #[test]
    fn a_join_with_no_top_shows_as_it_is() {
        let mut table = Table::default();
        table.row();
        cell(&mut table, "x", 1, Merge::Continue);
        assert_eq!(table.html(), "<table class=\"office-table\"><tr><td>x</td></tr></table>");
    }

    #[test]
    fn libreoffice_cells_span_and_cover() {
        let mut table = Table::default();
        table.row();
        table.cell();
        let top = table.current().unwrap();
        top.html.push_str("Big");
        (top.across, top.down) = (2, 2);
        table.cell();
        table.current().unwrap().covered = true;
        table.row();
        for _ in 0..2 {
            table.cell();
            table.current().unwrap().covered = true;
        }
        assert_eq!(table.html(), "<table class=\"office-table\"><tr><td colspan=\"2\" rowspan=\"2\">Big</td></tr><tr></tr></table>");
    }
}
