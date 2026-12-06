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

#[cfg(test)]
mod tests {
    use std::fs::{self, File};
    use std::os::unix::fs::PermissionsExt;
    use std::sync::Arc;

    use agent_interface_roster::profiles::Profile as ReaderProfile;
    use agent_interface_roster::sheets::{
        Client, Error, Grid, Id, Input, Order, RangeQuery, Value as Result_,
    };

    use super::super::serve::{Profile, Served, Workload, listen};
    use super::*;

    fn served(spec: Spec) -> Served {
        let profile = Profile {
            id: "0a1b2c3d4e5f".into(),
            instance: "0190c3a2c1107a3b8c9d0e1f2a3b4c5d".into(),
            machine: "5f2c9e0d1b7a4e38".into(),
            protocol: 2,
        };
        let workload = Workload {
            sheets: spec,
            ..Workload::default()
        };
        Served::with_workload(profile, 0, 0, 1, workload, &|| Ok(())).unwrap()
    }

    /// The app's Sheets reader, connected to a served profile over its own
    /// private socket.
    struct Reader {
        _directory: tempfile::TempDir,
        served: Arc<Served>,
        client: Client,
    }

    fn reader(count: usize, case: Option<Case>) -> Reader {
        let directory = tempfile::tempdir().unwrap();
        fs::set_permissions(directory.path(), fs::Permissions::from_mode(0o700)).unwrap();
        let socket = directory.path().join("p.sock");
        let served = Arc::new(served(Spec { count, case }));
        let log = File::create(directory.path().join("requests.jsonl")).unwrap();
        listen(Arc::clone(&served), &socket, log).unwrap();
        let entry = served
            .profile
            .entry(&socket, &directory.path().join("tmux.sock"));
        let profile = ReaderProfile::parse(&serde_json::to_vec(&entry).unwrap()).unwrap();
        let client = Client::bound(profile.connect().unwrap());
        Reader {
            _directory: directory,
            served,
            client,
        }
    }

    fn sheet(workbook: usize) -> Id {
        Id::parse(sheet_id(workbook)).unwrap()
    }

    fn query(revision: usize, row_offset: usize, rows: usize, columns: usize) -> RangeQuery {
        RangeQuery {
            sheet_id: sheet(0),
            revision_id: Id::parse(revision_id(0, revision)).unwrap(),
            tab_id: Id::parse(tab_id(0, 0)).unwrap(),
            row_offset,
            row_limit: rows,
            column_offset: 0,
            column_limit: columns,
            order: Order::Canonical,
        }
    }

    fn at(grid: &Grid, row: usize, column: usize) -> Option<&agent_interface_roster::sheets::Cell> {
        grid.cell(
            &Id::parse(row_id(row)).unwrap(),
            &Id::parse(column_id(column)).unwrap(),
        )
    }

    fn row_indices(grid: &Grid) -> Vec<usize> {
        grid.rows.iter().map(|row| row.index).collect()
    }

    #[test]
    fn every_case_name_reads_back() {
        let mut cases = vec![Case::MetadataShrink, Case::RangeShrink, Case::RepeatCursor];
        for edge in [Edge::Below, Edge::At, Edge::Above] {
            cases.extend([
                Case::Tabs(edge),
                Case::Rows(edge),
                Case::Columns(edge),
                Case::Cursor(edge),
                Case::Title(edge),
                Case::TabName(edge),
                Case::Text(edge),
                Case::Formula(edge),
                Case::Result(edge),
                Case::Display(edge),
                Case::MetadataBytes(edge),
                Case::RangeBytes(edge),
            ]);
        }
        for case in cases {
            assert_eq!(Case::parse(&case.name()), Ok(case));
        }
        assert!(Case::parse("rows-over").is_err());
        assert!(Case::parse("lines-at").is_err());
        assert!(
            Spec {
                count: 0,
                case: Some(Case::RangeShrink)
            }
            .check()
            .is_err()
        );
        for case in [
            Case::Cursor(Edge::At),
            Case::RepeatCursor,
            Case::MetadataShrink,
        ] {
            let spec = |count| Spec {
                count,
                case: Some(case),
            };
            assert!(spec(PAGE_DEFAULT).check().is_err(), "{}", case.name());
            assert!(spec(PAGE_DEFAULT + 1).check().is_ok(), "{}", case.name());
        }
        assert!(
            Spec {
                count: MAX_WORKBOOKS + 1,
                case: None
            }
            .check()
            .is_err()
        );
    }

    #[test]
    fn the_catalog_pages_by_cursor_newest_first() {
        let served = served(Spec {
            count: 120,
            case: None,
        });
        let sheets = &served.sheets;
        let (status, first) = sheets.list(None, None);
        assert_eq!(status, 200);
        assert_eq!(first["items"].as_array().unwrap().len(), 50);
        assert_eq!(first["items"][0]["sheet_id"], sheet_id(0));
        assert_eq!(first["items"][0]["revision_id"], revision_id(0, 2));
        let cursor = first["next_cursor"].as_str().unwrap().to_owned();
        let (_, second) = sheets.list(Some("50"), Some(&cursor));
        assert_eq!(second["items"][0]["sheet_id"], sheet_id(50));
        let (_, last) = sheets.list(Some("50"), Some(second["next_cursor"].as_str().unwrap()));
        assert_eq!(last["items"].as_array().unwrap().len(), 20);
        assert_eq!(last["next_cursor"], Value::Null);
        assert_eq!(sheets.list(Some("101"), None).0, 422);
        assert_eq!(sheets.list(Some("0"), None).0, 422);
        // Without --sheets the catalog is empty, as before.
        let none = super::super::serve::Served::with_workload(
            served.profile.clone(),
            0,
            0,
            1,
            Workload::default(),
            &|| Ok(()),
        )
        .unwrap();
        let (status, empty) = none.sheets.list(None, None);
        assert_eq!((status, empty["items"].as_array().unwrap().len()), (200, 0));
    }

    #[test]
    fn the_large_workbook_reads_through_the_app_s_reader() {
        let reader = reader(3, None);
        let client = &reader.client;
        let catalog = client.list_all().unwrap();
        assert_eq!(catalog.len(), 3);
        let latest = client.record(&sheet(0), None).unwrap();
        assert_eq!(latest.revision_id.to_string(), revision_id(0, 2));
        assert_eq!(
            (latest.tabs[0].row_count, latest.tabs[0].column_count),
            (ROWS, COLUMNS)
        );
        let history = client.history(&sheet(0), None).unwrap();
        let revisions: Vec<String> = history
            .items
            .iter()
            .map(|record| record.revision_id.to_string())
            .collect();
        assert_eq!(revisions, [revision_id(0, 2), revision_id(0, 1)]);
        let older = client
            .record(&sheet(0), Some(&Id::parse(revision_id(0, 1)).unwrap()))
            .unwrap();
        assert_eq!(older.current_revision_id, latest.revision_id);
        assert_ne!(older.content_sha256, latest.content_sha256);

        // The app's first viewport: 40 rows by 12 columns.
        let viewport = client.range(&query(2, 0, 40, 12)).unwrap();
        assert_eq!(row_indices(&viewport), (1..=40).collect::<Vec<_>>());
        assert_eq!(at(&viewport, 1, 1).unwrap().display, "top-left");
        assert!(at(&viewport, 1, 12).is_none(), "a blank is absent");
        let blank = at(&viewport, FORMATTED_BLANK.0, FORMATTED_BLANK.1);
        assert!(blank.is_none(), "column 30 is outside the viewport");
        assert_eq!(viewport.next_row_offset, Some(40));

        // The opposite corner, off screen.
        let mut corner = query(2, ROWS - 40, 40, 12);
        corner.column_offset = COLUMNS - 12;
        let corner = client.range(&corner).unwrap();
        assert_eq!(at(&corner, ROWS, COLUMNS).unwrap().display, "bottom-right");
        assert_eq!(corner.next_row_offset, None);

        // The dense range, 2,000 cells in one page.
        let dense = client.range(&query(2, 1, 100, 20)).unwrap();
        let mut populated = 0;
        for row in DENSE_ROWS {
            for column in 1..=DENSE_COLUMNS {
                let cell = at(&dense, row, column).unwrap();
                assert_eq!(cell.value, Result_::Number(dense_value(row, column)));
                populated += 1;
            }
        }
        assert_eq!(populated, 2_000);

        // Formulas carry their input and the calculated result.
        let mut formulas = query(2, 1, 100, 1);
        formulas.column_offset = FORMULA_COLUMN - 1;
        let formulas = client.range(&formulas).unwrap();
        let cell = at(&formulas, 7, FORMULA_COLUMN).unwrap();
        assert_eq!(cell.input, Some(Input::Formula("=A7+B7".into())));
        assert_eq!(
            cell.value,
            Result_::Number(dense_value(7, 1) + dense_value(7, 2))
        );

        // A blank with only a number format.
        let mut formatted = query(2, 2, 1, 1);
        formatted.column_offset = FORMATTED_BLANK.1 - 1;
        let formatted = client.range(&formatted).unwrap();
        let cell = at(&formatted, FORMATTED_BLANK.0, FORMATTED_BLANK.1).unwrap();
        assert_eq!(
            (cell.input.as_ref(), &cell.value),
            (None, &Result_::Blank(()))
        );
        assert_eq!(cell.number_format.as_deref(), Some("0.00"));
    }

    #[test]
    fn rows_keep_their_identity_across_sorting_and_revisions() {
        let reader = reader(1, None);
        let client = &reader.client;
        let view = |revision, offset, rows| {
            let mut sorted = query(revision, offset, rows, 1);
            sorted.order = Order::View;
            client.range(&sorted).unwrap()
        };
        let numbers = |grid: &Grid| -> Vec<f64> {
            grid.rows
                .iter()
                .filter_map(|row| match &at(grid, row.index, 1)?.value {
                    Result_::Number(value) => Some(*value),
                    _ => None,
                })
                .collect()
        };
        // Ascending: the header, then the blank rows in canonical order,
        // then the numbers.
        let first = view(1, 0, 40);
        let mut leading = vec![1];
        leading.extend(102..141);
        assert_eq!(row_indices(&first), leading);
        let tail = view(1, ROWS - 100, 100);
        let up = numbers(&tail);
        assert_eq!(up.len(), 100);
        assert!(up.windows(2).all(|pair| pair[0] <= pair[1]));
        // Descending, the current revision: the header, then the numbers.
        let current = view(2, 0, 101);
        assert_eq!(current.rows[0].index, 1);
        let down = numbers(&current);
        assert_eq!(down.len(), 100);
        assert!(down.windows(2).all(|pair| pair[0] >= pair[1]));
        // The same canonical row has the same identity in either order.
        for grid in [&first, &tail, &current] {
            for row in &grid.rows {
                assert_eq!(row.row_id.to_string(), row_id(row.index));
            }
        }
        // Revisiting the older revision gives the same page again.
        let again = view(1, 0, 40);
        assert_eq!(row_indices(&again), row_indices(&first));
        assert_eq!(again.revision_id.to_string(), revision_id(0, 1));
    }

    #[test]
    fn the_reader_s_own_range_bounds_refuse_before_any_request() {
        let reader = reader(1, None);
        let client = &reader.client;
        assert!(client.range(&query(2, 0, 200, 10)).is_ok());
        assert_eq!(
            client.range(&query(2, 0, 201, 1)).unwrap_err(),
            Error::Invalid
        );
        assert!(client.range(&query(2, 0, 20, 100)).is_ok());
        assert_eq!(
            client.range(&query(2, 0, 1, 101)).unwrap_err(),
            Error::Invalid
        );
        assert!(client.range(&query(2, 0, 100, 20)).is_ok());
        assert_eq!(
            client.range(&query(2, 0, 100, 21)).unwrap_err(),
            Error::Invalid
        );
    }

    #[test]
    fn the_catalog_is_read_to_twenty_pages_and_no_further() {
        for (count, readable) in [(950, true), (1_000, true), (1_001, false)] {
            let reader = reader(count, None);
            match reader.client.list_all() {
                Ok(records) => {
                    assert!(readable, "{count}");
                    assert_eq!(records.len(), count);
                }
                Err(error) => {
                    assert!(!readable, "{count}");
                    assert_eq!(error, Error::Unreadable);
                }
            }
        }
    }

    /// Reads what a case changes: the catalog, or the first viewport.
    fn read(case: Case) -> Result<(), Error> {
        // More than a page, so the catalog carries a cursor.
        let reader = reader(60, Some(case));
        match case {
            Case::Text(_)
            | Case::Formula(_)
            | Case::Result(_)
            | Case::Display(_)
            | Case::RangeBytes(_) => {
                // The app's first viewport, in saved-view order; the case
                // cell is in the pinned header row.
                let mut viewport = query(2, 0, 40, 12);
                viewport.order = Order::View;
                let grid = reader.client.range(&viewport)?;
                let cell = at(&grid, CASE_CELL.0, CASE_CELL.1);
                assert_eq!(cell.is_some(), !matches!(case, Case::RangeBytes(_)));
                Ok(())
            }
            _ => reader.client.list_all().map(drop),
        }
    }

    #[test]
    fn each_bound_accepts_below_and_at_and_refuses_above() {
        let bounds: [fn(Edge) -> Case; 12] = [
            Case::Tabs,
            Case::Rows,
            Case::Columns,
            Case::Cursor,
            Case::Title,
            Case::TabName,
            Case::Text,
            Case::Formula,
            Case::Result,
            Case::Display,
            Case::MetadataBytes,
            Case::RangeBytes,
        ];
        for bound in bounds {
            for edge in [Edge::Below, Edge::At] {
                let case = bound(edge);
                assert_eq!(read(case), Ok(()), "{}", case.name());
            }
            let case = bound(Edge::Above);
            assert_eq!(read(case), Err(Error::Unreadable), "{}", case.name());
        }
    }

    #[test]
    fn serialized_sizes_land_exactly_on_their_bound() {
        for edge in [Edge::Below, Edge::At, Edge::Above] {
            let served = served(Spec {
                count: 2,
                case: Some(Case::MetadataBytes(edge)),
            });
            let (_, body) = served.respond("GET", "/api/sheets?limit=50");
            assert_eq!(body.len(), edge.of(METADATA_BYTES));
            let served = super::tests::served(Spec {
                count: 1,
                case: Some(Case::RangeBytes(edge)),
            });
            let target = format!(
                "/api/sheets/{}/tabs/{}/range?revision_id={}&row_offset=0&row_limit=40&column_offset=0&column_limit=12&order=canonical",
                sheet_id(0),
                tab_id(0, 0),
                revision_id(0, 2)
            );
            let (status, body) = served.respond("GET", &target);
            assert_eq!((status, body.len()), (200, edge.of(RANGE_BYTES)));
        }
        // A sparse page, and two overlapping ones, are filled the same way
        // without touching their cells.
        for edge in [Edge::At, Edge::Above] {
            let reader = reader(1, Some(Case::RangeBytes(edge)));
            let mut blank = query(2, 500, 1, 1);
            blank.column_offset = 100;
            let result = reader.client.range(&blank);
            match edge {
                Edge::Above => assert_eq!(result.unwrap_err(), Error::Unreadable),
                _ => assert!(at(&result.unwrap(), 501, 101).is_none()),
            }
        }
        let reader = reader(1, Some(Case::RangeBytes(Edge::At)));
        let wide = reader.client.range(&query(2, 0, 40, 12)).unwrap();
        let narrow = reader.client.range(&query(2, 4, 4, 2)).unwrap();
        assert_eq!(
            at(&wide, 7, 2).unwrap().display,
            at(&narrow, 7, 2).unwrap().display
        );
        assert_eq!(
            at(&wide, 7, 2).unwrap().display,
            format!("{}", dense_value(7, 2))
        );
        // The formula's bound counts bytes, not characters.
        let formula_case = super::tests::served(Spec {
            count: 1,
            case: Some(Case::Formula(Edge::At)),
        });
        let Some(Cell { input, .. }) = formula_case.sheets.case_cell() else {
            panic!("a case cell");
        };
        let formula = input["value"].as_str().unwrap();
        assert_eq!(formula.len(), FORMULA_BYTES);
        assert!(formula.chars().count() < FORMULA_BYTES);
        // Units: the title and tab name count characters of three bytes, the
        // text input counts bytes of two-byte characters.
        let served = super::tests::served(Spec {
            count: 1,
            case: Some(Case::Title(Edge::At)),
        });
        let title = served.sheets.record(0, 2)["title"]
            .as_str()
            .unwrap()
            .to_owned();
        assert_eq!((title.chars().count(), title.len()), (240, 720));
        let text = sized('é', TEXT_BYTES);
        assert_eq!((text.len(), text.chars().count()), (16_384, 8_192));
    }

    #[test]
    fn oversized_pages_shrink_until_they_fit() {
        let reader = reader(60, Some(Case::MetadataShrink));
        assert_eq!(reader.client.list_all().unwrap().len(), 60);
        assert!(reader.served.sheets.page_refusals.load(Ordering::Relaxed) >= 1);

        let reader = super::tests::reader(1, Some(Case::RangeShrink));
        let grid = reader.client.range(&query(2, 0, 40, 12)).unwrap();
        assert!(grid.rows.len() < 40 || grid.columns.len() < 12);
        assert_eq!(grid.rows[0].index, 1);
        assert!(reader.served.sheets.range_refusals.load(Ordering::Relaxed) >= 1);
    }

    #[test]
    fn a_repeated_cursor_is_refused() {
        let reader = reader(120, Some(Case::RepeatCursor));
        assert_eq!(reader.client.list_all().unwrap_err(), Error::Unreadable);
    }
}
