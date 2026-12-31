//! Named documents of one program in one SQLite file.
//!
//! A write is one transaction with a rollback journal, so a process or a
//! computer that dies while writing leaves the documents as they were before.
//! Nothing stays open between calls: the file can be copied to another computer
//! whenever the program does not write.

use std::path::Path;
use std::time::Duration;

use rusqlite::{Connection, OptionalExtension as _, TransactionBehavior};

/// Marks the file as a document store: "LunD".
const APPLICATION_ID: i32 = 0x4c75_6e44;
/// Changes with the tables. A file of a later version is refused unchanged.
const FORMAT: i32 = 1;
/// How long a call waits for another process that writes the same file.
const BUSY: Duration = Duration::from_secs(1);

#[derive(Debug, thiserror::Error)]
pub enum DocumentStoreError {
    #[error("{0} was written by a newer version of LunCoSim (format {1}); it is left as it is")]
    Newer(String, i32),
    #[error("{0} is another program's database")]
    Foreign(String),
    #[error("{0}: {1}")]
    Sqlite(String, rusqlite::Error),
    #[error("{0}: {1}")]
    Io(String, std::io::Error),
}

type Result<T> = std::result::Result<T, DocumentStoreError>;

/// An open document store.
pub struct DocumentStore {
    connection: Connection,
    path: String,
}

impl DocumentStore {
    /// Open the store at `path`. A missing one is created with the documents
    /// that `first` gives, all or none of them.
    pub fn open(path: &Path, first: impl FnOnce() -> Vec<(String, String)>) -> Result<Self> {
        let name = path.display().to_string();
        let io = |error| DocumentStoreError::Io(name.clone(), error);
        if let Some(folder) = path.parent() {
            std::fs::create_dir_all(folder).map_err(io)?;
        }
        let connection =
            Connection::open(path).map_err(|e| DocumentStoreError::Sqlite(name.clone(), e))?;
        let mut store = Self {
            connection,
            path: name,
        };
        store.sql(|c| {
            c.busy_timeout(BUSY)?;
            c.pragma_update(None, "synchronous", "FULL")
        })?;
        if store.format()? == 0 {
            store.create(first)?;
        }
        Ok(store)
    }

    pub fn get(&self, name: &str) -> Result<Option<String>> {
        self.sql(|c| {
            c.query_row("SELECT text FROM document WHERE name = ?1", [name], |row| {
                row.get(0)
            })
            .optional()
        })
    }

    /// Replace the document `name`.
    pub fn put(&self, name: &str, text: &str) -> Result<()> {
        self.sql(|c| c.execute(PUT, [name, text])).map(drop)
    }

    /// The version of the tables, or 0 in a file without any.
    fn format(&self) -> Result<i32> {
        let read = |pragma: &str| {
            self.sql(|c| c.query_row(&format!("PRAGMA {pragma}"), [], |r| r.get::<_, i32>(0)))
        };
        let (application, format) = (read("application_id")?, read("user_version")?);
        let tables: i32 =
            self.sql(|c| c.query_row("SELECT count(*) FROM sqlite_master", [], |r| r.get(0)))?;
        match (application, format) {
            (0, 0) if tables == 0 => Ok(0),
            (APPLICATION_ID, FORMAT) => Ok(FORMAT),
            (APPLICATION_ID, later) => Err(DocumentStoreError::Newer(self.path.clone(), later)),
            _ => Err(DocumentStoreError::Foreign(self.path.clone())),
        }
    }

    fn create(&mut self, first: impl FnOnce() -> Vec<(String, String)>) -> Result<()> {
        let sqlite = |e| DocumentStoreError::Sqlite(self.path.clone(), e);
        // Immediate: of two processes that open a new store, one creates it.
        let transaction = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(sqlite)?;
        let made: i32 = transaction
            .query_row("PRAGMA user_version", [], |r| r.get(0))
            .map_err(sqlite)?;
        if made != 0 {
            return Ok(());
        }
        let fill = || {
            transaction.execute_batch(&format!(
                "CREATE TABLE document (name TEXT PRIMARY KEY, text TEXT NOT NULL) STRICT, WITHOUT ROWID;
                 PRAGMA application_id = {APPLICATION_ID};
                 PRAGMA user_version = {FORMAT};"
            ))?;
            for (name, text) in first() {
                transaction.execute(PUT, [&name, &text])?;
            }
            Ok(())
        };
        fill().map_err(sqlite)?;
        transaction.commit().map_err(sqlite)
    }

    fn sql<T>(&self, run: impl FnOnce(&Connection) -> rusqlite::Result<T>) -> Result<T> {
        run(&self.connection).map_err(|e| DocumentStoreError::Sqlite(self.path.clone(), e))
    }
}

const PUT: &str = "INSERT INTO document (name, text) VALUES (?1, ?2)
    ON CONFLICT (name) DO UPDATE SET text = excluded.text";

#[cfg(test)]
mod tests {
    use super::*;

    fn none() -> Vec<(String, String)> {
        Vec::new()
    }

    #[test]
    fn keeps_documents_and_takes_the_first_ones_once() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a/store.sqlite");
        let old = || vec![("log".to_owned(), "old".to_owned())];
        let store = DocumentStore::open(&path, old).unwrap();
        assert_eq!(store.get("log").unwrap().as_deref(), Some("old"));
        store.put("log", "new").unwrap();
        drop(store);
        let store = DocumentStore::open(&path, old).unwrap();
        assert_eq!(store.get("log").unwrap().as_deref(), Some("new"));
        assert_eq!(store.get("other").unwrap(), None);
    }

    #[test]
    fn leaves_a_newer_or_foreign_file_alone() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("store.sqlite");
        DocumentStore::open(&path, none)
            .unwrap()
            .put("log", "x")
            .unwrap();
        let change = |sql: &str| Connection::open(&path).unwrap().execute_batch(sql).unwrap();
        change("PRAGMA user_version = 2");
        let before = std::fs::read(&path).unwrap();
        assert!(matches!(
            DocumentStore::open(&path, none),
            Err(DocumentStoreError::Newer(_, 2))
        ));
        assert_eq!(std::fs::read(&path).unwrap(), before);
        change("PRAGMA application_id = 7");
        assert!(matches!(
            DocumentStore::open(&path, none),
            Err(DocumentStoreError::Foreign(_))
        ));
        std::fs::write(
            &path,
            "no database at all, but long enough to be read as one",
        )
        .unwrap();
        assert!(DocumentStore::open(&path, none).is_err());
    }

    /// This test program runs itself as the writer and kills it.
    #[test]
    fn a_killed_writer_leaves_a_whole_document() {
        const PATH: &str = "LUNCO_TEST_STORE";
        // Many pages, so that a write is not one step of the disk.
        let text = |n: u32| format!("{n:08}").repeat(20_000);
        if let Some(path) = std::env::var_os(PATH) {
            let store = DocumentStore::open(Path::new(&path), none).unwrap();
            let from: u32 = store
                .get("log")
                .unwrap()
                .map_or(0, |t| t[..8].parse().unwrap());
            for n in from + 1.. {
                store.put("log", &text(n)).unwrap();
            }
        }
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("store.sqlite");
        let mut last = 0;
        for turn in 0..100u64 {
            let mut writer = std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "document_store::tests::a_killed_writer_leaves_a_whole_document",
                ])
                .env(PATH, &path)
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .spawn()
                .unwrap();
            std::thread::sleep(Duration::from_millis(15 + turn * 7 % 40));
            writer.kill().unwrap();
            writer.wait().unwrap();
            let store = DocumentStore::open(&path, none).unwrap();
            if let Some(found) = store.get("log").unwrap() {
                let n: u32 = found[..8].parse().unwrap();
                assert!(found == text(n), "a mixed document after {turn} kills");
                assert!(n >= last, "a write was lost");
                last = n;
            }
        }
        assert!(last > 20, "the writer wrote only {last} times");
    }
}
