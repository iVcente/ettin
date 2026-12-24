//! The database that survives restarts.
//!
//! Each run, attempt and provider is one row with a JSON body, and so is the note about the machine.
//! The scheduler is the only writer and saves every change as one transaction, so a crash never leaves
//! half of a decision behind.

use crate::model::State;
use jiff::Timestamp;
use rusqlite::{Connection, OpenFlags, Transaction, params};
use serde::Serialize;
use serde::de::DeserializeOwned;
use std::collections::BTreeMap;
use std::path::Path;
use std::time::Duration;

/// The version of the table layout.
const SCHEMA_VERSION: i64 = 4;

/// The row of the table `machine` that holds [`State::outside_program`].
const OUTSIDE_PROGRAM: &str = "outside-program";

/// The statement that creates the table `machine`, which version 1 didn't have.
const CREATE_MACHINE: &str =
    "CREATE TABLE IF NOT EXISTS machine (id TEXT PRIMARY KEY, body TEXT NOT NULL) STRICT;";

/// The statement that creates the table `projects`, which came with version 3.
const CREATE_PROJECTS: &str =
    "CREATE TABLE IF NOT EXISTS projects (id TEXT PRIMARY KEY, body TEXT NOT NULL) STRICT;";

/// A problem with the database.
#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    /// SQLite reported a problem.
    #[error("database error: {0}")]
    Database(#[from] rusqlite::Error),
    /// A row holds something this version doesn't understand.
    #[error("a stored record is not readable: {0}")]
    Record(#[from] serde_json::Error),
    /// The file belongs to another version of ettin.
    #[error("the database has version {0}, this program needs version {SCHEMA_VERSION}")]
    Version(i64),
}

impl StoreError {
    /// Returns true if the database only waits for the scheduler to upgrade it.
    pub fn is_outdated(&self) -> bool {
        matches!(self, Self::Version(found) if *found < SCHEMA_VERSION)
    }
}

/// An open database.
#[derive(Debug)]
pub struct Store(Connection);

impl Store {
    /// Opens the database at `path` for the scheduler and creates it if necessary.
    ///
    /// # Errors
    ///
    /// Returns an error if the file can't be opened or belongs to another version.
    pub fn open(path: &Path) -> Result<Self, StoreError> {
        let connection = Connection::open(path)?;
        connection.busy_timeout(Duration::from_secs(5))?;
        connection.pragma_update(None, "journal_mode", "WAL")?;
        // The launch reservation has to be on the disk before a process starts.
        connection.pragma_update(None, "synchronous", "FULL")?;
        let found = version(&connection)?;
        match found {
            0 => connection.execute_batch(&format!(
                "BEGIN;
                CREATE TABLE runs (id TEXT PRIMARY KEY, body TEXT NOT NULL) STRICT;
                CREATE TABLE attempts (id TEXT PRIMARY KEY, body TEXT NOT NULL) STRICT;
                CREATE TABLE providers (id TEXT PRIMARY KEY, body TEXT NOT NULL) STRICT;
                CREATE TABLE events (number INTEGER PRIMARY KEY, at TEXT NOT NULL, text TEXT NOT NULL) STRICT;
                {CREATE_MACHINE}
                {CREATE_PROJECTS}
                PRAGMA user_version = {SCHEMA_VERSION};
                COMMIT;"
            ))?,
            1..SCHEMA_VERSION => {
                connection
                    .execute_batch(&format!("BEGIN; {CREATE_MACHINE} {CREATE_PROJECTS} COMMIT;"))?;
                let mut store = Self(connection);
                store.stop_waiting_projects()?;
                store
                    .0
                    .pragma_update(None, "user_version", SCHEMA_VERSION)?;
                return Ok(store);
            }
            _ => {}
        }
        Self::checked(connection)
    }

    /// Stops every project whose approved work isn't finished.
    ///
    /// Before version 4 the scheduler only ran when a person started it. Now it always does, and
    /// nobody should be surprised by work that begins on its own.
    fn stop_waiting_projects(&mut self) -> Result<(), StoreError> {
        let before = self.load()?;
        let mut after = before.clone();
        let runs = before.runs.values();
        for run in runs.filter(|run| run.approved_at.is_some() && !run.is_over()) {
            let project = after.projects.entry(run.project.clone()).or_default();
            project.stopped = true;
        }
        self.save(&before, &after, &[], Timestamp::now())
    }

    /// Opens the database at `path` without the ability to change it.
    ///
    /// # Errors
    ///
    /// Returns an error if the file doesn't exist, can't be opened or belongs to another version.
    pub fn open_read_only(path: &Path) -> Result<Self, StoreError> {
        let connection = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        connection.busy_timeout(Duration::from_secs(5))?;
        Self::checked(connection)
    }

    /// Wraps `connection` if its layout has the right version.
    fn checked(connection: Connection) -> Result<Self, StoreError> {
        match version(&connection)? {
            SCHEMA_VERSION => Ok(Self(connection)),
            other => Err(StoreError::Version(other)),
        }
    }

    /// Reads the whole state.
    ///
    /// # Errors
    ///
    /// Returns an error if a row can't be read.
    pub fn load(&self) -> Result<State, StoreError> {
        let mut machine: BTreeMap<String, Option<String>> = self.load_table("machine")?;
        Ok(State {
            runs: self.load_table("runs")?,
            attempts: self.load_table("attempts")?,
            providers: self.load_table("providers")?,
            projects: self.load_table("projects")?,
            outside_program: machine.remove(OUTSIDE_PROGRAM).flatten(),
        })
    }

    /// Reads every row of `table`.
    fn load_table<T: DeserializeOwned>(
        &self,
        table: &str,
    ) -> Result<BTreeMap<String, T>, StoreError> {
        let mut statement = self.0.prepare(&format!("SELECT id, body FROM {table}"))?;
        let rows = statement.query_map([], |row| Ok((row.get(0)?, row.get::<_, String>(1)?)))?;
        let mut records = BTreeMap::new();
        for row in rows {
            let (id, body): (String, String) = row?;
            records.insert(id, serde_json::from_str(&body)?);
        }
        Ok(records)
    }

    /// Copies the whole database to the new file `target`.
    ///
    /// # Errors
    ///
    /// Returns an error if the file exists or can't be written.
    pub fn back_up(&self, target: &Path) -> Result<(), StoreError> {
        self.0
            .execute("VACUUM INTO ?1", params![target.to_string_lossy()])?;
        Ok(())
    }

    /// Returns a number that changes whenever another connection saved something.
    ///
    /// # Errors
    ///
    /// Returns an error if the database can't be read.
    pub fn stamp(&self) -> Result<i64, StoreError> {
        Ok(self
            .0
            .query_row("PRAGMA data_version", [], |row| row.get(0))?)
    }

    /// Saves everything that differs between `before` and `after`, together with `events`.
    ///
    /// # Errors
    ///
    /// Returns an error if the transaction fails. Nothing is saved then.
    pub fn save(
        &mut self,
        before: &State,
        after: &State,
        events: &[String],
        now: Timestamp,
    ) -> Result<(), StoreError> {
        let transaction = self.0.transaction()?;
        save_table(&transaction, "runs", &before.runs, &after.runs)?;
        save_table(&transaction, "attempts", &before.attempts, &after.attempts)?;
        save_table(
            &transaction,
            "providers",
            &before.providers,
            &after.providers,
        )?;
        save_table(&transaction, "projects", &before.projects, &after.projects)?;
        let machine = |state: &State| {
            BTreeMap::from([(OUTSIDE_PROGRAM.to_owned(), state.outside_program.clone())])
        };
        save_table(&transaction, "machine", &machine(before), &machine(after))?;
        for event in events {
            transaction.execute(
                "INSERT INTO events (at, text) VALUES (?1, ?2)",
                params![now.to_string(), event],
            )?;
        }
        Ok(transaction.commit()?)
    }

    /// Returns all recorded events in order, each with its time.
    ///
    /// # Errors
    ///
    /// Returns an error if a row can't be read.
    pub fn events(&self) -> Result<Vec<(String, String)>, StoreError> {
        let mut statement = self
            .0
            .prepare("SELECT at, text FROM events ORDER BY number")?;
        let rows = statement.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?;
        Ok(rows.collect::<Result<_, _>>()?)
    }
}

/// Returns the layout version of the database, zero for a new file.
fn version(connection: &Connection) -> Result<i64, StoreError> {
    Ok(connection.query_row("PRAGMA user_version", [], |row| row.get(0))?)
}

/// Writes the records of `after` that are new or different, and deletes those that are gone.
fn save_table<T: Serialize + PartialEq>(
    transaction: &Transaction<'_>,
    table: &str,
    before: &BTreeMap<String, T>,
    after: &BTreeMap<String, T>,
) -> Result<(), StoreError> {
    let sql = format!(
        "INSERT INTO {table} (id, body) VALUES (?1, ?2) ON CONFLICT (id) DO UPDATE SET body = excluded.body"
    );
    let mut statement = transaction.prepare(&sql)?;
    for (id, record) in after {
        if before.get(id) != Some(record) {
            statement.execute(params![id, serde_json::to_string(record)?])?;
        }
    }
    let mut statement = transaction.prepare(&format!("DELETE FROM {table} WHERE id = ?1"))?;
    for id in before.keys().filter(|id| !after.contains_key(*id)) {
        statement.execute(params![id])?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Checks that a database of version 1 keeps its records and can hold the new note.
    #[test]
    fn older_databases_are_upgraded() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("ettin.db");
        let old = Connection::open(&path).unwrap();
        old.execute_batch(
            r#"CREATE TABLE runs (id TEXT PRIMARY KEY, body TEXT NOT NULL) STRICT;
            CREATE TABLE attempts (id TEXT PRIMARY KEY, body TEXT NOT NULL) STRICT;
            CREATE TABLE providers (id TEXT PRIMARY KEY, body TEXT NOT NULL) STRICT;
            CREATE TABLE events (number INTEGER PRIMARY KEY, at TEXT NOT NULL, text TEXT NOT NULL) STRICT;
            INSERT INTO providers VALUES ('claude', '{"quota_strikes": 2}');
            PRAGMA user_version = 1;"#,
        )
        .unwrap();
        drop(old);

        let mut store = Store::open(&path).unwrap();
        let before = store.load().unwrap();
        assert_eq!(before.providers["claude"].quota_strikes, 2);
        assert_eq!(before.outside_program, None);
        let after = State {
            outside_program: Some("an editor".to_owned()),
            ..before.clone()
        };
        store.save(&before, &after, &[], Timestamp::now()).unwrap();
        drop(store);
        assert_eq!(Store::open(&path).unwrap().load().unwrap(), after);
    }
}
