//! The `.tabsql` format (11. Workbooks, section 3). Files with the old extension `.armsql` use the same format.
//!
//! The text is the only model. Each change replaces a small part of the text, so comments, blank lines,
//! and line endings stay as the user wrote them.

pub mod params;

use crate::error::{CoreError, Result};
use crate::model::{CellSpec, ParamType, ParamValue, WorkbookProblem};
use crate::naming;
use std::ops::Range;

const HEADER: &str = "-- tabellica workbook ";
/// The header of workbooks that Armarium (the old name of Tabellica) wrote (ADR-0019).
/// Tabellica reads it, and keeps it when it writes the file.
const OLD_HEADER: &str = "-- armarium workbook ";
pub const FORMAT_VERSION: u32 = 1;

/// The extension of new workbook files.
pub const EXTENSION: &str = "tabsql";
/// The extension of workbook files that Armarium (the old name of Tabellica) made (ADR-0019).
pub const OLD_EXTENSION: &str = "armsql";

/// True if `ext` (lower case, without the dot) is the extension of a workbook file.
pub fn is_extension(ext: &str) -> bool {
    ext == EXTENSION || ext == OLD_EXTENSION
}

/// The text of a new workbook.
pub fn new_text() -> String {
    format!("{HEADER}{FORMAT_VERSION}\n")
}

#[derive(Debug, Clone, PartialEq)]
pub struct ParamDecl {
    pub param: ParamValue,
    /// The whole line, with its line ending.
    line: Range<usize>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct CellDecl {
    pub spec: CellSpec,
    /// The line of the directive, from 1.
    pub line: u32,
    /// The comments above the directive, the directive, and the SQL with the blank lines after it.
    block: Range<usize>,
    /// The line of the directive, without its line ending.
    directive: Range<usize>,
    /// The SQL without blank lines before it and spaces after it.
    sql: Range<usize>,
}

/// A parsed workbook.
#[derive(Debug, Clone, PartialEq)]
pub struct Document {
    text: String,
    pub params: Vec<ParamDecl>,
    pub cells: Vec<CellDecl>,
    pub problems: Vec<WorkbookProblem>,
}

/// A parameter for [`Document::set_params`].
#[derive(Debug, Clone)]
pub struct ParamEdit {
    /// The name before the change. `None`: a new parameter.
    pub old_name: Option<String>,
    pub param: ParamValue,
}

fn invalid(msg: impl Into<String>) -> CoreError {
    CoreError::InvalidArgument(msg.into())
}

/// The keyword and the rest of a directive line.
fn directive(line: &str) -> Option<(&str, &str)> {
    let rest = line.strip_prefix("--")?.trim_start().strip_prefix('@')?;
    let end = rest.find(char::is_whitespace).unwrap_or(rest.len());
    let (word, rest) = rest.split_at(end);
    matches!(word, "param" | "cell" | "output").then_some((word, rest.trim()))
}

fn parse_param(rest: &str) -> Result<ParamValue, String> {
    let syntax = || "write `-- @param <name> <type> = <default>`".to_string();
    let (decl, value) = rest.split_once('=').ok_or_else(syntax)?;
    let mut words = decl.split_whitespace();
    let (Some(name), Some(ty), None) = (words.next(), words.next(), words.next()) else {
        return Err(syntax());
    };
    if !params::is_param_name(name) {
        return Err(format!("'{name}' is not a parameter name"));
    }
    let param_type = match ty {
        "text" => ParamType::Text,
        "date" => ParamType::Date,
        "integer" => ParamType::Integer,
        _ => return Err(format!("the type '{ty}' is not text, date, or integer")),
    };
    Ok(ParamValue {
        name: name.into(),
        param_type,
        value: value.trim().into(),
    })
}

fn parse_cell(rest: &str) -> Result<CellSpec, String> {
    let (connection, target) = rest
        .split_once("->")
        .map(|(a, b)| (a.trim(), b.trim()))
        .filter(|(a, b)| !a.is_empty() && !b.is_empty())
        .ok_or("write `-- @cell <connection or local> -> <name>`")?;
    let (target, limit) = match target.rsplit_once(char::is_whitespace) {
        Some((t, l)) if l.starts_with("limit=") => {
            let n = l["limit=".len()..].parse().ok().filter(|n| *n > 0);
            (t.trim_end(), Some(n.ok_or("the limit is not a number")?))
        }
        _ => (target, None),
    };
    let target = naming::validate_table_name(target).map_err(|e| e.to_string())?;
    if connection.eq_ignore_ascii_case("local") {
        return match limit {
            None => Ok(CellSpec::Local { target }),
            Some(_) => Err("a local cell cannot have a limit".into()),
        };
    }
    Ok(CellSpec::Remote {
        connection: naming::validate_connection_name(connection).map_err(|e| e.to_string())?,
        target,
        limit,
    })
}

fn parse_output(rest: &str) -> Result<CellSpec, String> {
    let (name, path) = rest
        .split_once("->")
        .map(|(a, b)| (a.trim(), b.trim()))
        .filter(|(a, b)| !a.is_empty() && !b.is_empty())
        .ok_or("write `-- @output <name> -> <path>`")?;
    let ext = path.rsplit('.').next().unwrap_or("").to_ascii_lowercase();
    if !matches!(ext.as_str(), "csv" | "tsv" | "xlsx") {
        return Err("the output file must be .csv, .tsv, or .xlsx".into());
    }
    Ok(CellSpec::Output {
        name: name.into(),
        path: path.into(),
    })
}

/// The directive line of a cell. Parses the result again, so that a name cannot change the meaning.
fn cell_line(spec: &CellSpec) -> Result<String> {
    let line = match spec {
        CellSpec::Remote {
            connection,
            target,
            limit,
        } => {
            let limit = limit.map_or(String::new(), |n| format!(" limit={n}"));
            format!("-- @cell {} -> {}{limit}", connection.trim(), target.trim())
        }
        CellSpec::Local { target } => format!("-- @cell local -> {}", target.trim()),
        CellSpec::Output { name, path } => {
            format!("-- @output {} -> {}", name.trim(), path.trim())
        }
        CellSpec::Invalid { .. } => return Err(invalid("the cell is not valid")),
    };
    if line.contains(['\n', '\r']) {
        return Err(invalid("a name cannot have a line break"));
    }
    let parsed = match directive(&line) {
        Some(("cell", rest)) => parse_cell(rest),
        Some((_, rest)) => parse_output(rest),
        None => Err("the cell is not valid".into()),
    };
    let trimmed = |s: &str| s.trim().to_string();
    let want = match spec {
        CellSpec::Remote {
            connection,
            target,
            limit,
        } => CellSpec::Remote {
            connection: trimmed(connection),
            target: trimmed(target),
            limit: *limit,
        },
        CellSpec::Local { target } => CellSpec::Local {
            target: trimmed(target),
        },
        CellSpec::Output { name, path } => CellSpec::Output {
            name: trimmed(name),
            path: trimmed(path),
        },
        CellSpec::Invalid { .. } => spec.clone(),
    };
    match parsed.map_err(invalid)? {
        p if p == want => Ok(line),
        _ => Err(invalid("the name is not possible in a workbook")),
    }
}

fn param_line(p: &ParamValue) -> Result<String> {
    let ty = match p.param_type {
        ParamType::Text => "text",
        ParamType::Date => "date",
        ParamType::Integer => "integer",
    };
    if p.value.contains(['\n', '\r']) {
        return Err(invalid("a parameter value cannot have a line break"));
    }
    let line = format!("-- @param {} {ty} = {}", p.name.trim(), p.value.trim());
    parse_param(&line["-- @param ".len()..]).map_err(invalid)?;
    Ok(line.trim_end().to_string())
}

impl Document {
    /// Parses a text. Errors are in `problems`, so the user can repair the file in Tabellica.
    pub fn parse(text: impl Into<String>) -> Document {
        let mut doc = Document {
            text: text.into(),
            params: Vec::new(),
            cells: Vec::new(),
            problems: Vec::new(),
        };
        let text = doc.text.clone();
        let mut lines: Vec<(Range<usize>, &str)> = Vec::new();
        let mut pos = if text.starts_with('\u{feff}') { 3 } else { 0 };
        for l in text[pos..].split_inclusive('\n') {
            lines.push((pos..pos + l.len(), l.trim_end_matches(['\n', '\r'])));
            pos += l.len();
        }
        let mut problem = |line: usize, message: String| {
            doc.problems.push(WorkbookProblem {
                line: line as u32 + 1,
                message,
            })
        };
        let version = lines.first().and_then(|(_, l)| {
            l.strip_prefix(HEADER)
                .or_else(|| l.strip_prefix(OLD_HEADER))
        });
        match version {
            Some(v) if v.trim() == FORMAT_VERSION.to_string() => {}
            Some(v) => problem(
                0,
                format!(
                    "this version of Tabellica cannot read the workbook format '{}'",
                    v.trim()
                ),
            ),
            None => problem(
                0,
                format!("the first line must be `{HEADER}{FORMAT_VERSION}`"),
            ),
        }
        let directives: Vec<usize> = (0..lines.len())
            .filter(|i| directive(lines[*i].1).is_some())
            .collect();
        for (k, &i) in directives.iter().enumerate() {
            let end = directives.get(k + 1).copied().unwrap_or(lines.len());
            // The comments directly above the next directive belong to that directive.
            let body = i + 1..heading(&lines, i + 1, end);
            let first = body.clone().find(|j| !lines[*j].1.trim().is_empty());
            let start = lines[i].0.start;
            let sql = match first {
                Some(f) => {
                    let s = lines[f].0.start;
                    s..s + text[s..lines[body.end - 1].0.end].trim_end().len()
                }
                None => lines[i].0.end..lines[i].0.end,
            };
            let (word, rest) = directive(lines[i].1).unwrap_or_default();
            let spec = match word {
                "param" => match parse_param(rest) {
                    Ok(p) if doc.params.iter().any(|d| d.param.name == p.name) => {
                        problem(i, format!("the parameter :{} exists already", p.name));
                        None
                    }
                    Ok(param) => {
                        doc.params.push(ParamDecl {
                            param,
                            line: lines[i].0.clone(),
                        });
                        None
                    }
                    Err(e) => {
                        problem(i, e);
                        None
                    }
                },
                "cell" => Some(parse_cell(rest)),
                _ => Some(parse_output(rest)),
            };
            if !matches!(word, "cell") && has_sql(&text[sql.clone()]) {
                let line = first.unwrap_or(i);
                problem(line, "this SQL does not belong to a cell".into());
            }
            let Some(spec) = spec else { continue };
            let from = k.checked_sub(1).map_or(1, |p| directives[p] + 1).min(i);
            let head = heading(&lines, from, i);
            let spec = spec.unwrap_or_else(|e| {
                problem(i, e);
                CellSpec::Invalid {
                    text: lines[i].1.to_string(),
                }
            });
            doc.cells.push(CellDecl {
                spec,
                line: i as u32 + 1,
                block: lines[head].0.start..lines.get(body.end).map_or(text.len(), |l| l.0.start),
                directive: start..start + lines[i].1.len(),
                sql,
            });
        }
        let before = directives.first().copied().unwrap_or(lines.len());
        if let Some(i) = (1..before).find(|i| has_sql(lines[*i].1)) {
            problem(i, "this SQL does not belong to a cell".into());
        }
        doc.problems.sort_by_key(|p| p.line);
        doc
    }

    pub fn text(&self) -> &str {
        &self.text
    }

    pub fn values(&self) -> Vec<ParamValue> {
        self.params.iter().map(|p| p.param.clone()).collect()
    }

    /// The SQL of a cell with `\n` as the line ending.
    pub fn sql(&self, cell: usize) -> String {
        self.text[self.cells[cell].sql.clone()].replace("\r\n", "\n")
    }

    fn eol(&self) -> &'static str {
        match self.text.find('\n') {
            Some(i) if self.text[..i].ends_with('\r') => "\r\n",
            _ => "\n",
        }
    }

    /// Changes the line endings of a text from the editor to those of the file.
    fn with_eol(&self, text: &str) -> String {
        text.replace("\r\n", "\n").replace('\n', self.eol())
    }

    fn splice(&self, range: Range<usize>, new: &str) -> Document {
        let mut text = self.text.clone();
        text.replace_range(range, new);
        Document::parse(text)
    }

    /// Replaces the whole text. Keeps the line endings and the byte order mark of the file.
    pub fn set_text(&self, text: &str) -> Document {
        let bom = match self.text.starts_with('\u{feff}') {
            true => "\u{feff}",
            false => "",
        };
        let text = text.trim_start_matches('\u{feff}');
        Document::parse(format!("{bom}{}", self.with_eol(text)))
    }

    /// Replaces the SQL of a cell.
    pub fn set_sql(&self, cell: usize, sql: &str) -> Result<Document> {
        let c = &self.cells[cell];
        if matches!(c.spec, CellSpec::Output { .. }) {
            return Err(invalid("an output cell has no SQL"));
        }
        let new = self.with_eol(trim_sql(sql));
        let eol = self.eol();
        let mut out = String::new();
        if c.sql.start > 0 && !self.text[..c.sql.start].ends_with('\n') {
            out.push_str(eol);
        }
        out.push_str(&new);
        // Keep a blank line before the next directive. Without it, a comment at the end of the SQL
        // would belong to the next cell.
        let rest = &self.text[c.sql.end..];
        let gap = &rest[..rest.len() - rest.trim_start().len()];
        let want = if rest.trim().is_empty() { 1 } else { 2 };
        for _ in gap.matches('\n').count()..want {
            out.push_str(eol);
        }
        Ok(self.splice(c.sql.clone(), &out))
    }

    /// Replaces the directive of a cell.
    pub fn set_spec(&self, cell: usize, spec: &CellSpec) -> Result<Document> {
        Ok(self.splice(self.cells[cell].directive.clone(), &cell_line(spec)?))
    }

    /// Inserts a cell before the cell `at`, or at the end.
    pub fn insert_cell(&self, at: usize, spec: &CellSpec, sql: &str) -> Result<Document> {
        let eol = self.eol();
        let mut block = format!("{}{eol}", cell_line(spec)?);
        let sql = trim_sql(sql);
        if !sql.is_empty() && !matches!(spec, CellSpec::Output { .. }) {
            block.push_str(&format!("{}{eol}", self.with_eol(sql)));
        }
        let pos = self.cells.get(at).map(|c| c.block.start);
        let before = self.text[..pos.unwrap_or(self.text.len())].trim_end();
        let after = &self.text[pos.unwrap_or(self.text.len())..];
        let mut text = format!("{before}{eol}{eol}{block}");
        if !after.is_empty() {
            text.push_str(eol);
            text.push_str(after);
        }
        Ok(Document::parse(text))
    }

    pub fn remove_cell(&self, cell: usize) -> Document {
        self.splice(self.cells[cell].block.clone(), "")
    }

    /// Moves a cell so that its new index is `to`.
    pub fn move_cell(&self, cell: usize, to: usize) -> Document {
        if cell == to || to >= self.cells.len() {
            return self.clone();
        }
        let eol = self.eol();
        // Only the blocks of the cells move. Other text between them (parameters) stays.
        let mut blocks: Vec<String> = self
            .cells
            .iter()
            .map(|c| format!("{}{eol}", self.text[c.block.clone()].trim_end()))
            .collect();
        let block = blocks.remove(cell);
        blocks.insert(to, block);
        let mut text = String::new();
        let mut pos = 0;
        for (i, (c, block)) in self.cells.iter().zip(&blocks).enumerate() {
            text.push_str(&self.text[pos..c.block.start]);
            text.push_str(block);
            pos = c.block.end;
            if i + 1 < blocks.len() || pos < self.text.len() {
                text.push_str(eol);
            }
        }
        text.push_str(&self.text[pos..]);
        Document::parse(text)
    }

    /// Changes the value of one parameter.
    pub fn set_value(&self, name: &str, value: &str) -> Result<Document> {
        let d = self.params.iter().find(|d| d.param.name == name);
        let d = d.ok_or_else(|| params::not_declared(name))?;
        if value.contains(['\n', '\r']) {
            return Err(invalid("a parameter value cannot have a line break"));
        }
        // Only the value changes, so the user can align the declarations.
        let line = &self.text[d.line.clone()];
        let at = line.find('=').map_or(line.len(), |i| i + 1);
        let end = line.trim_end_matches(['\n', '\r']).len();
        let value = format!(" {}", value.trim());
        let range = d.line.start + at..d.line.start + end;
        Ok(self.splice(range, value.trim_end()))
    }

    /// Replaces the list of parameters. The lines of parameters that did not change stay.
    pub fn set_params(&self, edits: &[ParamEdit]) -> Result<Document> {
        let eol = self.eol();
        let mut names: Vec<&str> = Vec::new();
        for e in edits {
            let name = e.param.name.trim();
            if names.contains(&name) {
                return Err(invalid(format!("the parameter :{name} exists already")));
            }
            names.push(name);
        }
        let mut lines = String::new();
        for e in edits {
            let old = e.old_name.as_ref();
            let old = old.and_then(|n| self.params.iter().find(|d| &d.param.name == n));
            match old {
                Some(d) if d.param == e.param => {
                    lines.push_str(self.text[d.line.clone()].trim_end_matches(['\n', '\r']))
                }
                _ => lines.push_str(&param_line(&e.param)?),
            }
            lines.push_str(eol);
        }
        // All declarations go to the place of the first one, or after the header.
        let first = self.params.first().map(|d| d.line.start);
        let at = first.unwrap_or_else(|| self.text.find('\n').map_or(self.text.len(), |i| i + 1));
        let mut text = self.text[..at].to_string();
        if !text.is_empty() && !text.ends_with('\n') {
            text.push_str(eol);
        }
        text.push_str(&lines);
        let mut pos = at;
        for d in &self.params {
            text.push_str(&self.text[pos..d.line.start]);
            pos = d.line.end;
        }
        text.push_str(&self.text[pos..]);
        Ok(Document::parse(text))
    }
}

/// The SQL as [`Document::sql`] returns it after [`Document::set_sql`]. The UI has the same rule.
fn trim_sql(sql: &str) -> &str {
    let sql = sql.trim_end();
    let blank = sql.len() - sql.trim_start().len();
    let start = sql[..blank].rfind('\n').map_or(0, |i| i + 1);
    &sql[start..]
}

/// True if the text has more than comments and spaces.
fn has_sql(text: &str) -> bool {
    text.lines().any(|l| {
        let l = l.trim();
        !l.is_empty() && !l.starts_with("--")
    })
}

/// The first line of the comments directly above the line `end`. They must follow a blank line or
/// another directive (the line before `from`). Returns `end` if there are none.
fn heading(lines: &[(Range<usize>, &str)], from: usize, end: usize) -> usize {
    if end >= lines.len() {
        return end;
    }
    let mut i = end;
    while i > from && lines[i - 1].1.starts_with("--") {
        i -= 1;
    }
    let free = i == from || lines[i - 1].1.trim().is_empty();
    if free && i > from {
        i
    } else {
        end
    }
}

#[cfg(test)]
mod tests;
