//! How much of its file a database uses. SQLite never gives a deleted row's
//! pages back to the disk: they go on the file's free list, for the same
//! database's next rows.

use std::io::Read;
use std::path::Path;

use sql::rusqlite::{self, Connection};

/// The bytes of SQLite's header, at the start of every database file.
const HEADER_BYTES: usize = 100;
const MAGIC: &[u8] = b"SQLite format 3\0";

/// The pages of one database's file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct PageCounts {
    page_size: u64,
    pages: u64,
    free: u64,
}

impl PageCounts {
    /// An open database's, its open transaction's changes among them.
    pub(crate) fn of(connection: &Connection) -> Result<Self, rusqlite::Error> {
        let ask = |pragma: &str| -> Result<u64, rusqlite::Error> {
            let count: i64 = connection.query_row(pragma, [], |row| row.get(0))?;
            Ok(u64::try_from(count).unwrap_or(0))
        };
        Ok(Self {
            page_size: ask("PRAGMA page_size")?,
            pages: ask("PRAGMA page_count")?,
            free: ask("PRAGMA freelist_count")?,
        })
    }

    /// Those of the file at `path`, read from its header alone: opening each
    /// of a site's databases to ask would put others out of the ones kept
    /// open. `None` if it isn't a database, as an empty file isn't yet.
    pub(crate) fn of_closed(path: &Path) -> std::io::Result<Option<Self>> {
        let mut file = std::fs::File::open(path)?;
        let len = file.metadata()?.len();
        let mut header = [0_u8; HEADER_BYTES];
        match file.read_exact(&mut header) {
            Err(err) if err.kind() == std::io::ErrorKind::UnexpectedEof => return Ok(None),
            read => read?,
        }
        Ok(Self::of_header(&header, len))
    }

    fn of_header(header: &[u8; HEADER_BYTES], file_len: u64) -> Option<Self> {
        if !header.starts_with(MAGIC) {
            return None;
        }
        // The largest page, 65536 bytes, doesn't fit its two bytes: 1.
        let page_size = match u16::from_be_bytes(bytes_at(header, 16)?) {
            0 => return None,
            1 => 65_536,
            size => u64::from(size),
        };
        let word = |at| bytes_at(header, at).map(u32::from_be_bytes);
        // The count of pages is right only if what wrote the file last knew
        // to keep it (SQLite since 3.7.0): then the change counter it was
        // written at is the file's.
        let in_header = word(28)?;
        let pages = if in_header != 0 && word(24)? == word(92)? {
            u64::from(in_header)
        } else {
            file_len.checked_div(page_size)?
        };
        Some(Self {
            page_size,
            pages,
            free: u64::from(word(36)?),
        })
    }

    /// The bytes its data takes.
    pub(crate) fn used_bytes(self) -> u64 {
        self.pages
            .saturating_sub(self.free)
            .saturating_mul(self.page_size)
    }

    /// Whether enough of it is free to write it anew without that: a third,
    /// Chromium's share (`NeedsVacuum`, 33%).
    pub(crate) fn worth_shrinking(self) -> bool {
        self.free > 0 && self.free.saturating_mul(3) >= self.pages
    }
}

fn bytes_at<const N: usize>(header: &[u8; HEADER_BYTES], at: usize) -> Option<[u8; N]> {
    header.get(at..)?.first_chunk().copied()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn counts(pages: u64, free: u64) -> PageCounts {
        PageCounts {
            page_size: 4_096,
            pages,
            free,
        }
    }

    #[test]
    fn a_closed_files_header_says_what_sqlite_does() {
        let dir = base::ScopedTempDir::new("idb-pages").unwrap();
        let path = dir.path().join("a.sqlite");
        let open = Connection::open(&path).unwrap();
        open.execute_batch("CREATE TABLE t (b BLOB); INSERT INTO t VALUES (zeroblob(400000));")
            .unwrap();
        let full = PageCounts::of(&open).unwrap();
        assert_eq!(full.free, 0);
        assert!(full.used_bytes() > 400_000);
        open.execute_batch("DELETE FROM t;").unwrap();
        let emptied = PageCounts::of(&open).unwrap();
        assert_eq!(emptied.pages, full.pages);
        assert!(emptied.free > 90, "{emptied:?}");
        assert!(emptied.used_bytes() < 20_000);
        drop(open);
        assert_eq!(PageCounts::of_closed(&path).unwrap(), Some(emptied));

        // One that hasn't its count of pages: the file's length says it.
        let mut file = std::fs::read(&path).unwrap();
        file[92..96].copy_from_slice(&0_u32.to_be_bytes());
        file[28..32].copy_from_slice(&7_u32.to_be_bytes());
        std::fs::write(&path, &file).unwrap();
        assert_eq!(PageCounts::of_closed(&path).unwrap(), Some(emptied));
    }

    #[test]
    fn the_largest_page_is_read_as_what_it_is() {
        let mut header = [0_u8; HEADER_BYTES];
        header[..16].copy_from_slice(MAGIC);
        header[16..18].copy_from_slice(&1_u16.to_be_bytes());
        header[36..40].copy_from_slice(&1_u32.to_be_bytes());
        let counts = PageCounts::of_header(&header, 65_536 * 3).unwrap();
        assert_eq!(counts.used_bytes(), 65_536 * 2);
    }

    #[test]
    fn what_isnt_a_database_has_no_pages() {
        let dir = base::ScopedTempDir::new("idb-pages-none").unwrap();
        let path = dir.path().join("a.sqlite");
        for not_one in [Vec::new(), vec![b'S'; 50], vec![b'x'; 4_096]] {
            std::fs::write(&path, &not_one).unwrap();
            assert_eq!(PageCounts::of_closed(&path).unwrap(), None);
        }
        assert!(PageCounts::of_closed(&dir.path().join("none")).is_err());
    }

    #[test]
    fn a_third_free_is_worth_shrinking() {
        assert!(!counts(0, 0).worth_shrinking());
        assert!(!counts(100, 0).worth_shrinking());
        assert!(!counts(100, 33).worth_shrinking());
        assert!(counts(99, 33).worth_shrinking());
        assert!(counts(100, 34).worth_shrinking());
    }
}
