//! Sheets the stress test's served profile answers with, in Agent
//! Backbone's Sheets shapes: a catalog of workbooks paged by an opaque
//! cursor, one large workbook with two immutable revisions, and bounded range
//! pages in canonical or saved-view order.
//!
//! The large workbook's first tab is a sparse 10,000 by 256 grid with known
//! cells in opposite corners, a dense range of 2,000 numbers, a column of
//! formulas with their calculated results, and a formatted blank. Its two
//! revisions hold the same cells and sort the saved view in opposite
//! directions, so row and column identities can be checked across sorting
//! and across revisions. Every other workbook is a small one.
//!
//! A [`Case`] changes one bound at a time to one unit below, exactly at or
//! one unit above the app's limit, so a run can check which replies the app
//! accepts. These are deliberately shaped replies from a stand-in, not a test
//! of what Agent Backbone itself admits.

use std::sync::atomic::{AtomicU64, Ordering};

use serde_json::{Value, json};
use sha2::{Digest, Sha256};

/// Agent Backbone's page size when none is asked for, and its largest.
pub const PAGE_DEFAULT: usize = 50;
pub const PAGE_MAX: usize = 100;
/// The app's per-tab bounds.
pub const ROWS: usize = 10_000;
pub const COLUMNS: usize = 256;
pub const TABS: usize = 16;
/// The app's reply bounds: metadata pages and records, and range pages.
pub const METADATA_BYTES: usize = 1024 * 1024;
pub const RANGE_BYTES: usize = 4 * 1024 * 1024;
/// The app's per-cell bounds, in UTF-8 bytes.
pub const TEXT_BYTES: usize = 16 * 1024;
pub const FORMULA_BYTES: usize = 4 * 1024;
pub const RESULT_BYTES: usize = 64 * 1024;
/// The app's bounds in characters.
pub const CURSOR_CHARS: usize = 512;
pub const TITLE_CHARS: usize = 240;
pub const TAB_NAME_CHARS: usize = 31;
/// The most workbooks a profile serves: 21 full pages, one past what the app
/// reads.
pub const MAX_WORKBOOKS: usize = 21 * PAGE_DEFAULT;

/// The dense range: rows 2 to 101 by columns 1 to 20, 2,000 cells.
const DENSE_ROWS: std::ops::RangeInclusive<usize> = 2..=101;
const DENSE_COLUMNS: usize = 20;
/// The column of formulas beside it, `=A{row}+B{row}`.
const FORMULA_COLUMN: usize = 21;
/// Where a [`Case`] puts its boundary cell: row 1, column 2.
const CASE_CELL: (usize, usize) = (1, 2);
/// A blank cell that carries only a number format.
const FORMATTED_BLANK: (usize, usize) = (3, 30);

const AUTHOR_ID: &str = "a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0";

/// Which side of a bound a case sits on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Edge {
    Below,
    At,
    Above,
}

impl Edge {
    /// `limit` moved to this side of itself.
    pub fn of(self, limit: usize) -> usize {
        match self {
            Self::Below => limit - 1,
            Self::At => limit,
            Self::Above => limit + 1,
        }
    }
}

/// One deliberate change to what the profile serves.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Case {
    /// Tabs in the large workbook (16).
    Tabs(Edge),
    /// Rows in its first tab (10,000).
    Rows(Edge),
    /// Columns in its first tab (256).
    Columns(Edge),
    /// Characters in every next-page cursor (512), most of them multibyte.
    Cursor(Edge),
    /// Characters in the large workbook's title (240), each three bytes.
    Title(Edge),
    /// Characters in its first tab's name (31), each three bytes.
    TabName(Edge),
    /// UTF-8 bytes of the case cell's text input (16 KiB), mostly two-byte
    /// characters.
    Text(Edge),
    /// Bytes of the case cell's formula input (4 KiB).
    Formula(Edge),
    /// Bytes of the case cell's text result (64 KiB).
    Result(Edge),
    /// Bytes of the case cell's display text (64 KiB).
    Display(Edge),
    /// Serialized bytes of the first catalog page (1 MiB), padded with
    /// characters JSON escapes. Above the bound the reply is sent anyway, as
    /// a malformed one.
    MetadataBytes(Edge),
    /// Serialized bytes of every range page (4 MiB), likewise.
    RangeBytes(Edge),
    /// Every workbook carries a long description, so a full first page is
    /// refused as too large and the app asks again for fewer.
    MetadataShrink,
    /// Range pages over 64 KiB are refused as too large, so the app's first
    /// viewport shrinks before it succeeds.
    RangeShrink,
    /// The second catalog page repeats the first page's cursor.
    RepeatCursor,
}

impl Case {
    /// Every case, by the name `--sheet-case` takes.
    pub fn parse(name: &str) -> Result<Self, String> {
        let fixed = match name {
            "metadata-shrink" => Some(Self::MetadataShrink),
            "range-shrink" => Some(Self::RangeShrink),
            "repeat-cursor" => Some(Self::RepeatCursor),
            _ => None,
        };
        if let Some(case) = fixed {
            return Ok(case);
        }
        let (bound, edge) = name
            .rsplit_once('-')
            .ok_or_else(|| format!("--sheet-case: cannot use {name:?}"))?;
        let edge = match edge {
            "below" => Edge::Below,
            "at" => Edge::At,
            "above" => Edge::Above,
            _ => return Err(format!("--sheet-case: cannot use {name:?}")),
        };
        Ok(match bound {
            "tabs" => Self::Tabs(edge),
            "rows" => Self::Rows(edge),
            "columns" => Self::Columns(edge),
            "cursor" => Self::Cursor(edge),
            "title" => Self::Title(edge),
            "tab-name" => Self::TabName(edge),
            "text" => Self::Text(edge),
            "formula" => Self::Formula(edge),
            "result" => Self::Result(edge),
            "display" => Self::Display(edge),
            "metadata-bytes" => Self::MetadataBytes(edge),
            "range-bytes" => Self::RangeBytes(edge),
            _ => return Err(format!("--sheet-case: cannot use {name:?}")),
        })
    }

    /// The name `--sheet-case` takes for this case.
    pub fn name(self) -> String {
        let (bound, edge) = match self {
            Self::MetadataShrink => return "metadata-shrink".into(),
            Self::RangeShrink => return "range-shrink".into(),
            Self::RepeatCursor => return "repeat-cursor".into(),
            Self::Tabs(edge) => ("tabs", edge),
            Self::Rows(edge) => ("rows", edge),
            Self::Columns(edge) => ("columns", edge),
            Self::Cursor(edge) => ("cursor", edge),
            Self::Title(edge) => ("title", edge),
            Self::TabName(edge) => ("tab-name", edge),
            Self::Text(edge) => ("text", edge),
            Self::Formula(edge) => ("formula", edge),
            Self::Result(edge) => ("result", edge),
            Self::Display(edge) => ("display", edge),
            Self::MetadataBytes(edge) => ("metadata-bytes", edge),
            Self::RangeBytes(edge) => ("range-bytes", edge),
        };
        let edge = match edge {
            Edge::Below => "below",
            Edge::At => "at",
            Edge::Above => "above",
        };
        format!("{bound}-{edge}")
    }
}

/// What `--sheets` and `--sheet-case` ask for.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Spec {
    /// Workbooks in the catalog, the large one first; 0 serves none.
    pub count: usize,
    pub case: Option<Case>,
}

impl Spec {
    pub fn check(&self) -> Result<(), String> {
        if self.count > MAX_WORKBOOKS {
            return Err(format!("--sheets: at most {MAX_WORKBOOKS}"));
        }
        if self.case.is_some() && self.count == 0 {
            return Err("--sheet-case needs --sheets".into());
        }
        // These cases act on a second catalog page.
        let paged = matches!(
            self.case,
            Some(Case::Cursor(_) | Case::RepeatCursor | Case::MetadataShrink)
        );
        if paged && self.count <= PAGE_DEFAULT {
            return Err(format!(
                "--sheet-case {}: needs more than {PAGE_DEFAULT} --sheets",
                self.case.map(Case::name).unwrap_or_default()
            ));
        }
        Ok(())
    }
}

/// A 32-digit hexadecimal identity, as Agent Backbone's UUIDs are written
/// without hyphens.
fn id(kind: u8, n: u64) -> String {
    format!("{kind:02x}{n:030x}")
}

pub fn sheet_id(workbook: usize) -> String {
    id(0x51, workbook as u64)
}

pub fn revision_id(workbook: usize, revision: usize) -> String {
    id(0x52, ((workbook as u64) << 8) | revision as u64)
}

pub fn tab_id(workbook: usize, tab: usize) -> String {
    id(0x53, ((workbook as u64) << 8) | tab as u64)
}

/// Row and column identities depend only on the canonical index, so they
/// stay the same across sorting and revisions.
pub fn row_id(index: usize) -> String {
    id(0x54, index as u64)
}

pub fn column_id(index: usize) -> String {
    id(0x55, index as u64)
}

/// A dense cell's number: spread over 0..1000 so sorting reorders rows.
pub fn dense_value(row: usize, column: usize) -> f64 {
    ((row * 7919 + column * 104_729) % 1000) as f64
}

/// `count` characters of `unit`, then ASCII `x` to fill `bytes` exactly.
fn sized(unit: char, bytes: usize) -> String {
    let mut text = String::with_capacity(bytes);
    while text.len() + unit.len_utf8() <= bytes {
        text.push(unit);
    }
    while text.len() < bytes {
        text.push('x');
    }
    text
}

/// One cell, as the range reply carries it.
struct Cell {
    input: Value,
    value: Value,
    display: String,
    number_format: Option<&'static str>,
}

fn number(value: f64) -> Value {
    json!({"kind": "number", "value": value})
}

fn text(value: String) -> Value {
    json!({"kind": "text", "value": value})
}

/// The served Sheets.
pub struct Sheets {
    pub spec: Spec,
    /// Range pages refused as too large, for the tests and the run's record.
    pub range_refusals: AtomicU64,
    /// Catalog pages refused as too large.
    pub page_refusals: AtomicU64,
}

impl Sheets {
    pub fn new(spec: Spec) -> Self {
        Self {
            spec,
            range_refusals: AtomicU64::new(0),
            page_refusals: AtomicU64::new(0),
        }
    }

    fn revisions(&self, workbook: usize) -> usize {
        if workbook == 0 { 2 } else { 1 }
    }

    fn tabs(&self, workbook: usize) -> usize {
        match self.spec.case {
            Some(Case::Tabs(edge)) if workbook == 0 => edge.of(TABS),
            _ if workbook == 0 => 2,
            _ => 1,
        }
    }

    /// Rows and columns of a tab.
    fn size(&self, workbook: usize, tab: usize) -> (usize, usize) {
        if workbook != 0 || tab != 0 {
            return (2, 2);
        }
        let rows = match self.spec.case {
            Some(Case::Rows(edge)) => edge.of(ROWS),
            _ => ROWS,
        };
        let columns = match self.spec.case {
            Some(Case::Columns(edge)) => edge.of(COLUMNS),
            _ => COLUMNS,
        };
        (rows, columns)
    }

    fn title(&self, workbook: usize) -> String {
        match self.spec.case {
            Some(Case::Title(edge)) if workbook == 0 => "表".repeat(edge.of(TITLE_CHARS)),
            _ if workbook == 0 => "Stress sheet".into(),
            _ => format!("Small sheet {workbook}"),
        }
    }

    fn tab_name(&self, workbook: usize, tab: usize) -> String {
        match self.spec.case {
            Some(Case::TabName(edge)) if workbook == 0 && tab == 0 => {
                "表".repeat(edge.of(TAB_NAME_CHARS))
            }
            _ if workbook == 0 && tab == 0 => "Sparse".into(),
            _ => format!("Tab {}", tab + 1),
        }
    }

    /// The saved view: the large tab pins row 1 as its header and sorts
    /// the rest by column A, ascending in the first revision and descending
    /// in the second.
    fn view(&self, workbook: usize, tab: usize, revision: usize) -> Value {
        if workbook == 0 && tab == 0 {
            let direction = if revision == 1 { "asc" } else { "desc" };
            json!({"header_row_id": row_id(1), "sort": [{"column_id": column_id(1), "direction": direction}], "filters": []})
        } else {
            json!({"header_row_id": null, "sort": [], "filters": []})
        }
    }

    /// One revision's record. The large workbook's second revision is the
    /// current one.
    pub fn record(&self, workbook: usize, revision: usize) -> Value {
        let current = self.revisions(workbook);
        let tabs: Vec<Value> = (0..self.tabs(workbook))
            .map(|tab| {
                let (rows, columns) = self.size(workbook, tab);
                json!({
                    "tab_id": tab_id(workbook, tab),
                    "name": self.tab_name(workbook, tab),
                    "row_count": rows,
                    "column_count": columns,
                    "view": self.view(workbook, tab, revision),
                })
            })
            .collect();
        let digest = Sha256::digest(format!("sheet {workbook} revision {revision}").as_bytes());
        // Minutes before 2026-01-03 00:00 UTC; every workbook fits in two days.
        let ago = |n: usize| {
            let at = 3 * 1440 - 1 - n;
            format!(
                "2026-01-{:02}T{:02}:{:02}:00Z",
                1 + at / 1440,
                at / 60 % 24,
                at % 60
            )
        };
        // Newer workbooks are listed first; the large one is the newest.
        let age = workbook * 2 + (current - revision);
        let mut record = json!({
            "sheet_id": sheet_id(workbook),
            "title": self.title(workbook),
            "author_id": AUTHOR_ID,
            "author_name": "stress",
            "agent_name": "stress",
            "current_revision_id": revision_id(workbook, current),
            "revision_id": revision_id(workbook, revision),
            "parent_revision_id": (revision > 1).then(|| revision_id(workbook, revision - 1)),
            "created_at": ago(workbook * 2 + current),
            "updated_at": ago(age),
            "editor_kind": "agent",
            "editor_id": AUTHOR_ID,
            "editor_name": "stress",
            "calculation_engine": "stress",
            "calculation_version": "1",
            "tabs": tabs,
            "content_sha256": digest.iter().map(|b| format!("{b:02x}")).collect::<String>(),
        });
        if self.spec.case == Some(Case::MetadataShrink) {
            // Fifty of these exceed the 1 MiB page, twenty-five do not.
            record["description"] = json!("d".repeat(30_000));
        }
        record
    }

    /// The cursor for the page that starts at `offset`.
    fn cursor(&self, offset: usize) -> String {
        let mut cursor = format!("c{offset}-");
        if let Some(Case::Cursor(edge)) = self.spec.case {
            let chars = edge.of(CURSOR_CHARS);
            let used = cursor.chars().count();
            cursor.push_str(&"表".repeat(chars.saturating_sub(used)));
        }
        cursor
    }

    /// The offset a cursor names: its digits after `c`, before any
    /// percent-encoded padding.
    fn offset(cursor: &str) -> Option<usize> {
        let digits: String = cursor
            .strip_prefix('c')?
            .chars()
            .take_while(char::is_ascii_digit)
            .collect();
        digits.parse().ok()
    }

    /// One page of `total` items from `cursor`, each made by `item` only
    /// when its page is asked for.
    fn page(
        &self,
        total: usize,
        item: &dyn Fn(usize) -> Value,
        limit: Option<&str>,
        cursor: Option<&str>,
        catalog: bool,
    ) -> (u16, Value) {
        let limit = match limit.map(str::parse::<usize>) {
            None => PAGE_DEFAULT,
            Some(Ok(limit)) if (1..=PAGE_MAX).contains(&limit) => limit,
            Some(_) => return (422, json!({"detail": {"code": "invalid_limit"}})),
        };
        let start = match cursor.map(Self::offset) {
            None => 0,
            Some(Some(offset)) if offset <= total => offset,
            Some(_) => return (422, json!({"detail": {"code": "invalid_cursor"}})),
        };
        let end = (start + limit).min(total);
        let next = if catalog && self.spec.case == Some(Case::RepeatCursor) && start > 0 {
            // Send the app back to the page it has already read.
            Some(self.cursor(start))
        } else {
            (end < total).then(|| self.cursor(end))
        };
        let items: Vec<Value> = (start..end).map(item).collect();
        let mut page = json!({"items": items, "next_cursor": next});
        if catalog
            && start == 0
            && end > 0
            && let Some(Case::MetadataBytes(edge)) = self.spec.case
        {
            page["items"][0]["description"] = json!("");
            let with_field = serde_json::to_vec(&page)
                .expect("JSON values serialize")
                .len();
            let target = edge.of(METADATA_BYTES);
            page["items"][0]["description"] = json!(escaped(target.saturating_sub(with_field)));
        }
        let bytes = serde_json::to_vec(&page)
            .expect("JSON values serialize")
            .len();
        let malformed = matches!(self.spec.case, Some(Case::MetadataBytes(_)));
        if bytes > METADATA_BYTES && !malformed {
            self.page_refusals.fetch_add(1, Ordering::Relaxed);
            return (413, json!({"detail": {"code": "response_too_large"}}));
        }
        (200, page)
    }

    /// `GET /api/sheets`: the latest revision of each workbook, newest first.
    pub fn list(&self, limit: Option<&str>, cursor: Option<&str>) -> (u16, Value) {
        let item = |workbook| self.record(workbook, self.revisions(workbook));
        self.page(self.spec.count, &item, limit, cursor, true)
    }

    fn workbook(&self, sheet: &str) -> Option<usize> {
        (0..self.spec.count).find(|&workbook| sheet_id(workbook) == sheet)
    }

    fn revision(&self, workbook: usize, revision: Option<&str>) -> Option<usize> {
        match revision {
            None => Some(self.revisions(workbook)),
            Some(wanted) => {
                (1..=self.revisions(workbook)).find(|&r| revision_id(workbook, r) == wanted)
            }
        }
    }

    /// `GET /api/sheets/{sheet}[?revision_id=…]`.
    pub fn detail(&self, sheet: &str, revision: Option<&str>) -> (u16, Value) {
        let Some(workbook) = self.workbook(sheet) else {
            return (404, json!({"detail": {"code": "not_found"}}));
        };
        match self.revision(workbook, revision) {
            Some(revision) => (200, self.record(workbook, revision)),
            None => (404, json!({"detail": {"code": "not_found"}})),
        }
    }

    /// `GET /api/sheets/{sheet}/revisions`: newest first.
    pub fn history(&self, sheet: &str, limit: Option<&str>, cursor: Option<&str>) -> (u16, Value) {
        let Some(workbook) = self.workbook(sheet) else {
            return (404, json!({"detail": {"code": "not_found"}}));
        };
        let newest = self.revisions(workbook);
        let item = |at: usize| self.record(workbook, newest - at);
        self.page(newest, &item, limit, cursor, false)
    }

    /// The cell at a canonical row and column, if it holds anything.
    fn cell(&self, workbook: usize, tab: usize, row: usize, column: usize) -> Option<Cell> {
        if workbook != 0 || tab != 0 {
            return (row == 1 && column == 1).then(|| Cell {
                input: text(format!("Small {workbook} tab {}", tab + 1)),
                value: text(format!("Small {workbook} tab {}", tab + 1)),
                display: format!("Small {workbook} tab {}", tab + 1),
                number_format: None,
            });
        }
        let (rows, columns) = self.size(workbook, tab);
        let plain = |label: &str| Cell {
            input: text(label.into()),
            value: text(label.into()),
            display: label.into(),
            number_format: None,
        };
        if (row, column) == (1, 1) {
            return Some(plain("top-left"));
        }
        if (row, column) == (rows, columns) {
            return Some(plain("bottom-right"));
        }
        if (row, column) == CASE_CELL
            && let Some(cell) = self.case_cell()
        {
            return Some(cell);
        }
        if (row, column) == FORMATTED_BLANK {
            return Some(Cell {
                input: Value::Null,
                value: json!({"kind": "blank", "value": null}),
                display: String::new(),
                number_format: Some("0.00"),
            });
        }
        if DENSE_ROWS.contains(&row) && (1..=DENSE_COLUMNS).contains(&column) {
            let value = dense_value(row, column);
            return Some(Cell {
                input: number(value),
                value: number(value),
                display: format!("{value}"),
                number_format: None,
            });
        }
        if DENSE_ROWS.contains(&row) && column == FORMULA_COLUMN {
            let value = dense_value(row, 1) + dense_value(row, 2);
            return Some(Cell {
                input: json!({"kind": "formula", "value": format!("=A{row}+B{row}")}),
                value: number(value),
                display: format!("{value}"),
                number_format: None,
            });
        }
        None
    }

    /// The boundary cell a case puts at row 1, column 2.
    fn case_cell(&self) -> Option<Cell> {
        let short = |input: Value| Cell {
            input,
            value: text("case".into()),
            display: "case".into(),
            number_format: None,
        };
        Some(match self.spec.case? {
            Case::Text(edge) => short(text(sized('é', edge.of(TEXT_BYTES)))),
            Case::Formula(edge) => {
                let bytes = edge.of(FORMULA_BYTES);
                let formula = format!("=A1&\"{}\"", sized('é', bytes - 6));
                debug_assert_eq!(formula.len(), bytes);
                short(json!({"kind": "formula", "value": formula}))
            }
            Case::Result(edge) => Cell {
                input: text("case".into()),
                value: text(sized('é', edge.of(RESULT_BYTES))),
                display: "case".into(),
                number_format: None,
            },
            Case::Display(edge) => Cell {
                input: text("case".into()),
                value: text("case".into()),
                display: sized('é', edge.of(RESULT_BYTES)),
                number_format: None,
            },
            _ => return None,
        })
    }

    /// Canonical row indices in the requested order.
    fn order(&self, workbook: usize, tab: usize, revision: usize, view: bool) -> Vec<usize> {
        let (rows, _) = self.size(workbook, tab);
        if !view || workbook != 0 || tab != 0 {
            return (1..=rows).collect();
        }
        // As Agent Backbone sorts: the header first, then the other rows by
        // column A, blanks before numbers, the whole order reversed for a
        // descending sort, ties kept in canonical order.
        let key = |row: usize| {
            if DENSE_ROWS.contains(&row) {
                (1, dense_value(row, 1))
            } else {
                (0, 0.0)
            }
        };
        let mut sorted: Vec<usize> = (2..=rows).collect();
        sorted.sort_by(|&a, &b| {
            let (a, b) = (key(a), key(b));
            let ordering = a.0.cmp(&b.0).then(a.1.total_cmp(&b.1));
            if revision == 1 {
                ordering
            } else {
                ordering.reverse()
            }
        });
        std::iter::once(1).chain(sorted).collect()
    }

    /// `GET /api/sheets/{sheet}/tabs/{tab}/range?…`: one page of rows and
    /// columns at one revision, with the sparse cells inside it.
    pub fn range(
        &self,
        sheet: &str,
        tab: &str,
        query: &dyn Fn(&str) -> Option<String>,
    ) -> (u16, Value) {
        let invalid = |code: &str| (422, json!({"detail": {"code": code}}));
        let Some(workbook) = self.workbook(sheet) else {
            return (404, json!({"detail": {"code": "not_found"}}));
        };
        let Some(revision) = self.revision(workbook, query("revision_id").as_deref()) else {
            return (404, json!({"detail": {"code": "not_found"}}));
        };
        let Some(tab_index) = (0..self.tabs(workbook)).find(|&t| tab_id(workbook, t) == tab) else {
            return (404, json!({"detail": {"code": "not_found"}}));
        };
        let number = |name: &str| query(name).and_then(|value| value.parse::<usize>().ok());
        let (Some(row_offset), Some(row_limit), Some(column_offset), Some(column_limit)) = (
            number("row_offset"),
            number("row_limit"),
            number("column_offset"),
            number("column_limit"),
        ) else {
            return invalid("invalid_range");
        };
        let view = match query("order").as_deref() {
            Some("view") => true,
            Some("canonical") | None => false,
            Some(_) => return invalid("invalid_order"),
        };
        if !(1..=200).contains(&row_limit)
            || !(1..=100).contains(&column_limit)
            || row_limit * column_limit > 2000
        {
            return invalid("invalid_range");
        }
        let (total_rows, total_columns) = self.size(workbook, tab_index);
        let order = self.order(workbook, tab_index, revision, view);
        let rows: Vec<usize> = order
            .iter()
            .copied()
            .skip(row_offset)
            .take(row_limit)
            .collect();
        let columns: Vec<usize> = (1..=total_columns)
            .skip(column_offset)
            .take(column_limit)
            .collect();
        let next = row_offset + rows.len();
        let mut cells = Vec::new();
        for &row in &rows {
            for &column in &columns {
                if let Some(cell) = self.cell(workbook, tab_index, row, column) {
                    cells.push(json!({
                        "row_id": row_id(row),
                        "column_id": column_id(column),
                        "input": cell.input,
                        "value": cell.value,
                        "display": cell.display,
                        "number_format": cell.number_format,
                    }));
                }
            }
        }
        let mut reply = json!({
            "sheet_id": sheet_id(workbook),
            "revision_id": revision_id(workbook, revision),
            "tab_id": tab_id(workbook, tab_index),
            "order": if view { "view" } else { "canonical" },
            "total_rows": total_rows,
            "total_columns": total_columns,
            "rows": rows.iter().map(|&index| json!({"row_id": row_id(index), "index": index})).collect::<Vec<_>>(),
            "columns": columns.iter().map(|&index| json!({"column_id": column_id(index), "index": index})).collect::<Vec<_>>(),
            "cells": cells,
            "next_row_offset": (next < total_rows).then_some(next),
        });
        if let Some(Case::RangeBytes(edge)) = self.spec.case {
            // A field the reader ignores fills the reply to the exact size,
            // leaving the cells as they are. Sent whatever its size: above
            // the bound it is a malformed reply.
            reply["padding"] = json!("");
            let base = serde_json::to_vec(&reply)
                .expect("JSON values serialize")
                .len();
            reply["padding"] = json!(escaped(edge.of(RANGE_BYTES).saturating_sub(base)));
            return (200, reply);
        }
        let budget = if self.spec.case == Some(Case::RangeShrink) {
            64 * 1024
        } else {
            RANGE_BYTES
        };
        if serde_json::to_vec(&reply)
            .expect("JSON values serialize")
            .len()
            > budget
        {
            self.range_refusals.fetch_add(1, Ordering::Relaxed);
            return (413, json!({"detail": {"code": "range_too_large"}}));
        }
        (200, reply)
    }
}

/// Text that serializes to exactly `bytes` more bytes than an empty string:
/// quotation marks, which JSON escapes to two bytes each, then one `x` if
/// an odd byte remains.
fn escaped(bytes: usize) -> String {
    let mut text = "\"".repeat(bytes / 2);
    if bytes % 2 == 1 {
        text.push('x');
    }
    text
}
