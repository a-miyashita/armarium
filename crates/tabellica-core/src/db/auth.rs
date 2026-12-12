//! The SQL sandbox: an authorizer with an allow list ([ADR-0009]).

use rusqlite::hooks::{AuthAction, AuthContext, Authorization};
use rusqlite::Connection;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::{Arc, Mutex};

/// Functions that user SQL can call (lowercase).
const ALLOWED_FUNCTIONS: &[&str] = &[
    // Core scalar functions
    "abs",
    "char",
    "coalesce",
    "concat",
    "concat_ws",
    "format",
    "glob",
    "hex",
    "if",
    "ifnull",
    "iif",
    "instr",
    "length",
    "like",
    "likelihood",
    "likely",
    "lower",
    "ltrim",
    "max",
    "min",
    "nullif",
    "octet_length",
    "printf",
    "quote",
    "random",
    "randomblob",
    "replace",
    "round",
    "rtrim",
    "sign",
    "soundex",
    "substr",
    "substring",
    "trim",
    "typeof",
    "unhex",
    "unicode",
    "unistr",
    "unistr_quote",
    "unlikely",
    "upper",
    "zeroblob",
    "changes",
    "total_changes",
    "last_insert_rowid",
    "sqlite_version",
    // Aggregate functions
    "avg",
    "count",
    "group_concat",
    "string_agg",
    "sum",
    "total",
    "median",
    "percentile",
    "percentile_cont",
    "percentile_disc",
    // Window functions
    "row_number",
    "rank",
    "dense_rank",
    "percent_rank",
    "cume_dist",
    "ntile",
    "lag",
    "lead",
    "first_value",
    "last_value",
    "nth_value",
    // Date and time functions
    "date",
    "time",
    "datetime",
    "julianday",
    "unixepoch",
    "strftime",
    "timediff",
    "current_date",
    "current_time",
    "current_timestamp",
    // Math functions
    "acos",
    "acosh",
    "asin",
    "asinh",
    "atan",
    "atan2",
    "atanh",
    "ceil",
    "ceiling",
    "cos",
    "cosh",
    "degrees",
    "exp",
    "floor",
    "ln",
    "log",
    "log10",
    "log2",
    "mod",
    "pi",
    "pow",
    "power",
    "radians",
    "sin",
    "sinh",
    "sqrt",
    "tan",
    "tanh",
    "trunc",
    // JSON functions
    "json",
    "jsonb",
    "json_array",
    "jsonb_array",
    "json_array_length",
    "json_error_position",
    "json_extract",
    "jsonb_extract",
    "json_insert",
    "jsonb_insert",
    "json_object",
    "jsonb_object",
    "json_patch",
    "jsonb_patch",
    "json_pretty",
    "json_remove",
    "jsonb_remove",
    "json_replace",
    "jsonb_replace",
    "json_set",
    "jsonb_set",
    "json_type",
    "json_valid",
    "json_quote",
    "json_group_array",
    "jsonb_group_array",
    "json_group_object",
    "jsonb_group_object",
    "->",
    "->>",
    // Tabellica functions
    "regexp",
    "regexp_replace",
    "normalize_nfkc",
];

/// Table-valued functions that user SQL can read.
const ALLOWED_TABLE_FUNCTIONS: &[&str] = &["json_each", "json_tree", "jsonb_each", "jsonb_tree"];

/// The prefix of the order tables (`engine::views::ord_table`).
const TRIGGER_TABLE_PREFIX: &str = "__arm_ord_";

const ROWID_NAMES: &[&str] = &["rowid", "oid", "_rowid_"];

/// The tables that user SQL can use.
#[derive(Debug, Default, Clone)]
pub struct Readable {
    /// Working tables: read and write.
    pub working: Vec<String>,
    /// Extracts: read only. The name of the attached database, and the name of its table.
    pub extracts: Vec<(String, String)>,
    /// Workbook results: read only. The name of the temporary view, and its result table.
    pub results: Vec<(String, String)>,
}

#[derive(Default)]
struct State {
    enabled: bool,
    /// Working tables that user SQL can read and write (folded names).
    working: HashSet<String>,
    /// Attached database → its data table (folded names). User SQL can only read them.
    extracts: HashMap<String, String>,
    /// Temporary view → its result table (folded names). User SQL reads the table only through the view.
    results: HashMap<String, String>,
    /// The attached databases that the statement reads.
    extract_reads: BTreeSet<String>,
    /// Forbid all writes (`query` tool and `--read-only`).
    read_only: bool,
    /// Tables that the statement writes (as SQLite reports them).
    writes: Vec<String>,
    /// The first operation that the authorizer refused.
    denied: Option<String>,
    /// A result table that the statement can fill (not counted as a write).
    result_target: Option<String>,
}

/// The result of one checked statement.
#[derive(Debug, Default, Clone)]
pub struct AuthReport {
    pub writes: Vec<String>,
    /// The attached databases that the statement reads.
    pub extract_reads: Vec<String>,
    pub denied: Option<String>,
}

/// Controls the authorizer of one connection.
#[derive(Clone)]
pub struct Sandbox {
    state: Arc<Mutex<State>>,
}

fn is_internal(name: &str) -> bool {
    name.to_ascii_lowercase().starts_with("__arm_")
}

/// The tables of the internal triggers.
///
/// SQLite also gives the name of a CTE as the accessor. So `WITH __arm_x AS (SELECT … FROM __arm_res_1)`
/// looks like a trigger. With this rule, such SQL can read only the row order of a table.
fn is_trigger_table(name: &str) -> bool {
    name.to_ascii_lowercase().starts_with(TRIGGER_TABLE_PREFIX)
}

impl Sandbox {
    /// Installs the authorizer. It allows everything until `begin` is called.
    pub fn install(conn: &Connection) -> rusqlite::Result<Sandbox> {
        let state = Arc::new(Mutex::new(State::default()));
        let s2 = state.clone();
        conn.authorizer(Some(move |ctx: AuthContext<'_>| -> Authorization {
            let mut st = s2.lock().unwrap_or_else(|e| e.into_inner());
            if !st.enabled {
                return Authorization::Allow;
            }
            if let Some(db) = extract_read(&st, &ctx) {
                st.extract_reads.insert(db);
            }
            match decide(&st, &ctx) {
                Ok(write) => {
                    if let Some(t) = write {
                        if !st.writes.iter().any(|w| w.eq_ignore_ascii_case(&t)) {
                            st.writes.push(t);
                        }
                    }
                    Authorization::Allow
                }
                Err(reason) => {
                    if st.denied.is_none() {
                        st.denied = Some(reason);
                    }
                    Authorization::Deny
                }
            }
        }))?;
        Ok(Sandbox { state })
    }

    /// Enables the checks for user SQL.
    pub fn begin(&self, tables: Readable, read_only: bool) {
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        st.enabled = true;
        st.working = tables
            .working
            .iter()
            .map(|n| n.to_ascii_lowercase())
            .collect();
        st.extracts = tables
            .extracts
            .iter()
            .map(|(db, t)| (db.to_ascii_lowercase(), t.to_ascii_lowercase()))
            .collect();
        st.results = tables
            .results
            .iter()
            .map(|(view, t)| (view.to_ascii_lowercase(), t.to_ascii_lowercase()))
            .collect();
        st.extract_reads.clear();
        st.read_only = read_only;
        st.writes.clear();
        st.denied = None;
        st.result_target = None;
    }

    /// Allows inserts into one result table (for `INSERT INTO result SELECT ...`).
    pub fn allow_result_target(&self, table: Option<String>) {
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        st.result_target = table.map(|t| t.to_ascii_lowercase());
    }

    /// Clears the report of the last statement. The checks stay enabled.
    pub fn reset_report(&self) {
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        st.writes.clear();
        st.extract_reads.clear();
        st.denied = None;
    }

    pub fn report(&self) -> AuthReport {
        let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        AuthReport {
            writes: st.writes.clone(),
            extract_reads: st.extract_reads.iter().cloned().collect(),
            denied: st.denied.clone(),
        }
    }

    /// Disables the checks (for the internal SQL of the application).
    pub fn end(&self) {
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        st.enabled = false;
    }
}

fn is_extract(st: &State, db: &str, table: &str) -> bool {
    st.extracts
        .get(&db.to_ascii_lowercase())
        .is_some_and(|t| t.eq_ignore_ascii_case(table))
}

/// The attached database, if the action reads the data table of an extract.
///
/// For a table with no used column (`SELECT count(*) FROM orders`), SQLite gives an empty column name and
/// the database name as the user wrote it, so normally none. SQL names are unique in the workspace, so
/// the table name is sufficient in that case.
fn extract_read(st: &State, ctx: &AuthContext<'_>) -> Option<String> {
    let AuthAction::Read {
        table_name,
        column_name,
    } = ctx.action
    else {
        return None;
    };
    match ctx.database_name {
        Some(db) => is_extract(st, db, table_name).then(|| db.to_ascii_lowercase()),
        None if column_name.is_empty() => st
            .extracts
            .iter()
            .find(|(_, t)| t.eq_ignore_ascii_case(table_name))
            .map(|(db, _)| db.clone()),
        None => None,
    }
}

/// True if the action reads a workbook result: the view itself, or the result table through its view.
///
/// For a view with no used column (`SELECT count(*) FROM report`), SQLite also reports a read of the
/// result table with an empty column name and without an accessor. This read gives only the number of
/// rows, and the cell can read all rows of its results anyway.
fn result_read(st: &State, ctx: &AuthContext<'_>, table: &str, column: &str) -> bool {
    let table = table.to_ascii_lowercase();
    match ctx.database_name {
        Some("main") => {
            let through = |view: &str| st.results.get(&view.to_ascii_lowercase()) == Some(&table);
            ctx.accessor.is_some_and(through)
                || (column.is_empty() && st.results.values().any(|t| *t == table))
        }
        Some("temp") => st.results.contains_key(&table),
        _ => false,
    }
}

/// Returns `Ok(Some(table))` for an allowed write, `Ok(None)` for another allowed
/// operation, and `Err(reason)` for a refused operation.
fn decide(st: &State, ctx: &AuthContext<'_>) -> Result<Option<String>, String> {
    let internal_trigger = ctx.accessor.map(is_internal).unwrap_or(false);
    let in_main = matches!(ctx.database_name, None | Some("main"));
    let extract = |t: &str| ctx.database_name.is_some_and(|db| is_extract(st, db, t));
    let working = |t: &str| in_main && st.working.contains(&t.to_ascii_lowercase());
    match ctx.action {
        AuthAction::Select | AuthAction::Recursive => Ok(None),
        AuthAction::Read {
            table_name,
            column_name,
        } => {
            if working(table_name)
                || extract_read(st, ctx).is_some()
                || result_read(st, ctx, table_name, column_name)
                || (internal_trigger && is_trigger_table(table_name))
                || ALLOWED_TABLE_FUNCTIONS.contains(&table_name.to_ascii_lowercase().as_str())
            {
                Ok(None)
            } else {
                Err(format!("reading table {table_name}"))
            }
        }
        AuthAction::Insert { table_name }
        | AuthAction::Delete { table_name }
        | AuthAction::Update { table_name, .. }
            if extract(table_name) =>
        {
            Err(format!(
                "writing the extract {table_name} (use \"Duplicate as scratch\" to edit the data)"
            ))
        }
        AuthAction::Insert { table_name }
            if in_main
                && st.result_target.as_deref()
                    == Some(table_name.to_ascii_lowercase().as_str()) =>
        {
            Ok(None)
        }
        AuthAction::Insert { table_name } | AuthAction::Delete { table_name } => {
            write_target(st, table_name, internal_trigger, working(table_name))
        }
        AuthAction::Update {
            table_name,
            column_name,
        } => {
            if ROWID_NAMES.contains(&column_name.to_ascii_lowercase().as_str()) && !internal_trigger
            {
                return Err(format!("updating the {column_name} of {table_name}"));
            }
            write_target(st, table_name, internal_trigger, working(table_name))
        }
        AuthAction::Function { function_name } => {
            if ALLOWED_FUNCTIONS.contains(&function_name.to_ascii_lowercase().as_str()) {
                Ok(None)
            } else {
                Err(format!("function {function_name}()"))
            }
        }
        AuthAction::Pragma { pragma_name, .. } => Err(format!("PRAGMA {pragma_name}")),
        AuthAction::Attach { .. } => Err("ATTACH".into()),
        AuthAction::Detach { .. } => Err("DETACH".into()),
        AuthAction::Transaction { .. } => Err("transaction control".into()),
        AuthAction::Savepoint { .. } => Err("SAVEPOINT".into()),
        AuthAction::AlterTable { table_name, .. } => Err(format!("ALTER TABLE {table_name}")),
        AuthAction::Analyze { .. } => Err("ANALYZE".into()),
        AuthAction::Reindex { .. } => Err("REINDEX".into()),
        AuthAction::CreateTable { .. }
        | AuthAction::CreateTempTable { .. }
        | AuthAction::CreateIndex { .. }
        | AuthAction::CreateTempIndex { .. }
        | AuthAction::CreateView { .. }
        | AuthAction::CreateTempView { .. }
        | AuthAction::CreateTrigger { .. }
        | AuthAction::CreateTempTrigger { .. }
        | AuthAction::CreateVtable { .. } => Err("CREATE".into()),
        AuthAction::DropTable { .. }
        | AuthAction::DropTempTable { .. }
        | AuthAction::DropIndex { .. }
        | AuthAction::DropTempIndex { .. }
        | AuthAction::DropView { .. }
        | AuthAction::DropTempView { .. }
        | AuthAction::DropTrigger { .. }
        | AuthAction::DropTempTrigger { .. }
        | AuthAction::DropVtable { .. } => Err("DROP".into()),
        AuthAction::Unknown { code, .. } => {
            // SQLITE_COPY (0) is obsolete. VACUUM is reported as an unknown code in some builds.
            Err(format!("operation code {code}"))
        }
        _ => Err("operation".into()),
    }
}

fn write_target(
    st: &State,
    table: &str,
    internal_trigger: bool,
    is_working: bool,
) -> Result<Option<String>, String> {
    if internal_trigger && is_trigger_table(table) {
        return Ok(None);
    }
    if st.read_only {
        return Err(format!("writing table {table} (read-only)"));
    }
    if is_working {
        Ok(Some(table.to_string()))
    } else {
        Err(format!("writing table {table}"))
    }
}
