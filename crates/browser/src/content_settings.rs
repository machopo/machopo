//! Per-origin site permissions for a profile (Chromium's
//! `HostContentSettingsMap`): kept in memory for O(1) lookup on the UI thread
//! and persisted to the profile's `ContentSettings` SQLite database on a
//! dedicated writer thread when the profile is on disk.

use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, RwLock};
use std::thread::JoinHandle;
use std::time::Instant;

use crossbeam_channel::{Receiver, Sender};
use sql::Database;
use sql::rusqlite::params;

use crate::Profile;

/// The database's filename in the profile's folder.
const DATABASE: &str = "ContentSettings";

/// Setting name for unprompted popups (`ContentSettingsType::POPUPS`).
const SETTING_POPUPS: &str = "popups";

/// Stored integer value for `CONTENT_SETTING_ALLOW`.
const VALUE_ALLOW: i64 = 1;

/// Schema migrations for `ContentSettings`, indexed by `PRAGMA user_version`.
const MIGRATIONS: &[&str] = &["CREATE TABLE content_settings (
        origin TEXT NOT NULL,
        setting TEXT NOT NULL,
        value INTEGER NOT NULL,
        PRIMARY KEY (origin, setting)
    ) WITHOUT ROWID;"];

/// The profile's per-origin content settings (Chromium's
/// `HostContentSettingsMap`). Clones share the same in-memory table and
/// background persistence thread (when the profile is backed by a directory).
#[derive(Clone)]
pub struct ContentSettings {
    shared: Arc<Shared>,
}

struct Shared {
    /// Serialized tuple origins currently allowed to open unprompted popups.
    allowed_popups: RwLock<HashSet<String>>,
    /// Disk writer thread, present only for disk-backed profiles whose database
    /// opened successfully.
    writer: Option<Writer>,
}

struct Writer {
    to_thread: Option<Sender<WriteTask>>,
    thread: Option<JoinHandle<()>>,
    /// Disconnected when the writer thread exits, giving [`ContentSettings::closed_by`]
    /// a deadline-bounded wait that `JoinHandle::join` does not provide.
    ended: Receiver<()>,
    /// Set when [`ContentSettings::close`] was called during shutdown.
    closed: AtomicBool,
}

impl Drop for Shared {
    fn drop(&mut self) {
        let Some(writer) = &mut self.writer else {
            return;
        };
        drop(writer.to_thread.take());
        // If shutdown already timed out waiting for this thread, let the
        // process exit rather than blocking indefinitely on a stuck disk.
        let given_up = *writer.closed.get_mut()
            && !matches!(
                writer.ended.try_recv(),
                Err(crossbeam_channel::TryRecvError::Disconnected)
            );
        if given_up {
            return;
        }
        if let Some(thread) = writer.thread.take() {
            drop(thread.join());
        }
    }
}

enum WriteTask {
    Set {
        origin: String,
        setting: &'static str,
        allow: bool,
    },
    /// Shutdown signal: finish queued writes, close the database, and exit.
    Close,
}

impl ContentSettings {
    /// Opens `profile`'s content settings: loaded synchronously from disk into
    /// memory if `profile` has a directory, with subsequent mutations written
    /// asynchronously on a dedicated thread. An in-memory profile keeps
    /// settings in memory only and spawns no thread.
    pub fn new(profile: &Profile) -> std::io::Result<Self> {
        let Some(dir) = profile.dir() else {
            return Ok(Self {
                shared: Arc::new(Shared {
                    allowed_popups: RwLock::new(HashSet::new()),
                    writer: None,
                }),
            });
        };

        let opened = Database::open(Some(dir), DATABASE).and_then(|mut database| {
            database.migrate(MIGRATIONS)?;
            Ok(database)
        });
        let mut database = match opened {
            Ok(database) => database,
            Err(error) => {
                tracing::warn!(%error, "couldn't open content settings database: kept in memory");
                return Ok(Self {
                    shared: Arc::new(Shared {
                        allowed_popups: RwLock::new(HashSet::new()),
                        writer: None,
                    }),
                });
            }
        };

        let allowed_popups = load_allowed_popups(&mut database);
        let (to_thread, tasks) = crossbeam_channel::unbounded();
        let (end, ended) = crossbeam_channel::bounded(0);
        let thread = std::thread::Builder::new()
            .name("ContentSettings".into())
            .spawn(move || {
                let _end: Sender<()> = end;
                run_writer(database, &tasks);
            })?;

        Ok(Self {
            shared: Arc::new(Shared {
                allowed_popups: RwLock::new(allowed_popups),
                writer: Some(Writer {
                    to_thread: Some(to_thread),
                    thread: Some(thread),
                    ended,
                    closed: AtomicBool::new(false),
                }),
            }),
        })
    }

    /// Whether `origin` is permitted to open unprompted popups.
    ///
    /// Opaque origins (`file:`, `data:`, `about:blank`, sandboxed documents
    /// without `allow-same-origin`) are never permitted by persisted settings
    /// and always return `false`.
    pub fn is_popup_allowed(&self, origin: &url::Origin) -> bool {
        if !origin.is_tuple() {
            return false;
        }
        let serialized = origin.ascii_serialization();
        let allowed = self
            .shared
            .allowed_popups
            .read()
            .unwrap_or_else(|e| e.into_inner());
        allowed.contains(&serialized)
    }

    /// Updates whether `origin` is allowed to open unprompted popups, queuing
    /// the change for disk persistence when backed by a profile directory.
    ///
    /// Returns `false` without mutating state if `origin` is opaque.
    pub fn set_popup_allowed(&self, origin: &url::Origin, allow: bool) -> bool {
        if !origin.is_tuple() {
            return false;
        }
        let serialized = origin.ascii_serialization();
        // Hold the write lock while enqueueing so concurrent toggles arrive at
        // the writer thread in the exact order applied to memory.
        let mut allowed = self
            .shared
            .allowed_popups
            .write()
            .unwrap_or_else(|e| e.into_inner());
        let changed = if allow {
            allowed.insert(serialized.clone())
        } else {
            allowed.remove(&serialized)
        };
        if changed
            && let Some(writer) = &self.shared.writer
            && let Some(to_thread) = &writer.to_thread
        {
            #[expect(
                clippy::let_underscore_must_use,
                reason = "legacy unhandled send result"
            )]
            let _ = to_thread.send(WriteTask::Set {
                origin: serialized,
                setting: SETTING_POPUPS,
                allow,
            });
        }
        true
    }

    /// Signals the writer thread to finish queued writes and close its
    /// database without waiting; [`closed_by`](Self::closed_by) waits.
    pub fn close(&self) {
        let Some(writer) = &self.shared.writer else {
            return;
        };
        writer.closed.store(true, Ordering::Relaxed);
        if let Some(to_thread) = &writer.to_thread {
            #[expect(
                clippy::let_underscore_must_use,
                reason = "legacy unhandled send result"
            )]
            let _ = to_thread.send(WriteTask::Close);
        }
    }

    /// Whether the writer thread started by a disk-backed profile has exited
    /// by `deadline` (always `true` for in-memory profiles).
    pub fn closed_by(&self, deadline: Instant) -> bool {
        let Some(writer) = &self.shared.writer else {
            return true;
        };
        matches!(
            writer.ended.recv_deadline(deadline),
            Err(crossbeam_channel::RecvTimeoutError::Disconnected)
        )
    }
}

fn load_allowed_popups(database: &mut Database) -> HashSet<String> {
    let loaded = database
        .connection()
        .prepare("SELECT origin FROM content_settings WHERE setting = ?1 AND value = ?2")
        .and_then(|mut statement| {
            statement
                .query_map(params![SETTING_POPUPS, VALUE_ALLOW], |row| {
                    row.get::<_, String>(0)
                })?
                .collect::<Result<HashSet<String>, _>>()
        });
    loaded.unwrap_or_else(|error| {
        tracing::warn!(%error, "couldn't read content settings");
        HashSet::new()
    })
}

fn run_writer(mut database: Database, tasks: &Receiver<WriteTask>) {
    while let Ok(task) = tasks.recv() {
        match task {
            WriteTask::Set {
                origin,
                setting,
                allow,
            } => {
                let result = if allow {
                    database.connection().execute(
                        "INSERT OR REPLACE INTO content_settings (origin, setting, value) \
                         VALUES (?1, ?2, ?3)",
                        params![origin, setting, VALUE_ALLOW],
                    )
                } else {
                    database.connection().execute(
                        "DELETE FROM content_settings WHERE origin = ?1 AND setting = ?2",
                        params![origin, setting],
                    )
                };
                if let Err(error) = result {
                    tracing::warn!(%error, "couldn't write content settings");
                }
            }
            WriteTask::Close => return,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::time::Duration;

    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir()
            .join(format!("machopo-content-settings-{}", std::process::id()))
            .join(name);
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    fn origin(raw: &str) -> url::Origin {
        url::Url::parse(raw).unwrap().origin()
    }

    #[test]
    fn in_memory_profile_toggles_tuple_origins_and_rejects_opaque() {
        let settings = ContentSettings::new(&Profile::in_memory()).unwrap();
        assert!(settings.shared.writer.is_none());
        assert!(settings.closed_by(Instant::now()));

        let example = origin("https://example.com/path");
        let other = origin("https://other.example/");
        let opaque = url::Origin::new_opaque();
        let file = origin("file:///tmp/index.html");
        let data = origin("data:text/html,<p>hi</p>");

        assert!(!settings.is_popup_allowed(&example));
        assert!(settings.set_popup_allowed(&example, true));
        assert!(settings.is_popup_allowed(&example));
        assert!(!settings.is_popup_allowed(&other));

        assert!(settings.set_popup_allowed(&example, false));
        assert!(!settings.is_popup_allowed(&example));

        for bad in [&opaque, &file, &data] {
            assert!(!settings.set_popup_allowed(bad, true));
            assert!(!settings.is_popup_allowed(bad));
        }
    }

    #[test]
    fn disk_profile_persists_allow_and_revoke_across_reopen() {
        let dir = scratch("persist");
        let a = origin("https://a.example:8443/page");
        let b = origin("http://b.example/");

        {
            let profile = Profile::open(&dir).unwrap();
            let settings = ContentSettings::new(&profile).unwrap();
            assert!(settings.shared.writer.is_some());
            assert!(settings.set_popup_allowed(&a, true));
            assert!(settings.set_popup_allowed(&b, true));
            settings.close();
            assert!(settings.closed_by(Instant::now() + Duration::from_secs(5)));
        }

        // Reopen and verify both origins were loaded synchronously.
        {
            let profile = Profile::open(&dir).unwrap();
            let settings = ContentSettings::new(&profile).unwrap();
            assert!(settings.is_popup_allowed(&a));
            assert!(settings.is_popup_allowed(&b));

            // Revoke `a`, keep `b`.
            assert!(settings.set_popup_allowed(&a, false));
            assert!(!settings.is_popup_allowed(&a));
            settings.close();
            assert!(settings.closed_by(Instant::now() + Duration::from_secs(5)));
        }

        // Reopen again and verify the revocation persisted.
        {
            let profile = Profile::open(&dir).unwrap();
            let settings = ContentSettings::new(&profile).unwrap();
            assert!(!settings.is_popup_allowed(&a));
            assert!(settings.is_popup_allowed(&b));
            settings.close();
            assert!(settings.closed_by(Instant::now() + Duration::from_secs(5)));
        }
    }

    #[test]
    fn corrupt_database_file_recovers_cleanly() {
        let dir = scratch("corrupt");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(DATABASE), b"not a sqlite database").unwrap();

        let a = origin("https://recovered.example/");
        {
            let profile = Profile::open(&dir).unwrap();
            let settings = ContentSettings::new(&profile).unwrap();
            assert!(!settings.is_popup_allowed(&a));
            assert!(settings.set_popup_allowed(&a, true));
            settings.close();
            assert!(settings.closed_by(Instant::now() + Duration::from_secs(5)));
        }
        assert!(dir.join(format!("{DATABASE}.corrupt")).exists());

        let profile = Profile::open(&dir).unwrap();
        let settings = ContentSettings::new(&profile).unwrap();
        assert!(settings.is_popup_allowed(&a));
        settings.close();
        assert!(settings.closed_by(Instant::now() + Duration::from_secs(5)));
    }

    #[test]
    fn closed_writer_given_up_on_is_let_go_on_drop() {
        let (release, held) = crossbeam_channel::bounded::<()>(0);
        let (to_thread, _tasks) = crossbeam_channel::unbounded();
        let (end, ended) = crossbeam_channel::bounded::<()>(0);
        let thread = std::thread::spawn(move || {
            let _end = end;
            let _ = held.recv();
        });
        let settings = ContentSettings {
            shared: Arc::new(Shared {
                allowed_popups: RwLock::new(HashSet::new()),
                writer: Some(Writer {
                    to_thread: Some(to_thread),
                    thread: Some(thread),
                    ended,
                    closed: AtomicBool::new(false),
                }),
            }),
        };
        settings.close();
        assert!(!settings.closed_by(Instant::now() + Duration::from_millis(20)));
        let dropped = std::thread::spawn(move || drop(settings));
        let deadline = Instant::now() + Duration::from_secs(10);
        while !dropped.is_finished() {
            assert!(Instant::now() < deadline, "drop waited for a stuck writer");
            std::thread::sleep(Duration::from_millis(10));
        }
        drop(release);
    }
}
