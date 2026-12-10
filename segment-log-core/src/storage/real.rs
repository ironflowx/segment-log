use super::*;
use std::{
    fs::{self, File, OpenOptions},
    io::{Read, Seek, SeekFrom, Write},
    os::unix::fs::FileExt,
    sync::{Arc, Mutex},
};
#[derive(Default)]
pub(crate) struct Real {
    /// The files opened last to be written, most recent last.
    written: Mutex<Vec<(PathBuf, Arc<File>)>>,
    /// Read-only handles of the files that lookups read last, most recent last, so that a read
    /// of a sealed segment costs no `open`.
    read: Mutex<Vec<(PathBuf, Arc<File>)>>,
}
/// Enough for a reader in each of several segments, and small beside a 32-descriptor limit.
const READ_HANDLES: usize = 8;
/// The newest segment, and the one the sealer is writing a closing run to (ADR 0067).
const WRITE_HANDLES: usize = 2;
fn find_handle(handles: &[(PathBuf, Arc<File>)], path: &Path) -> Option<Arc<File>> {
    let (_, file) = handles.iter().rev().find(|(kept, _)| kept == path)?;
    Some(file.clone())
}
fn keep_handle(
    handles: &mut Vec<(PathBuf, Arc<File>)>,
    most: usize,
    path: PathBuf,
    file: Arc<File>,
) {
    if handles.len() == most {
        handles.remove(0);
    }
    handles.push((path, file));
}
impl Real {
    // At most `WRITE_HANDLES` write handles and `READ_HANDLES` read handles are kept, so open
    // handles do not grow with the segment count. Open's reads keep none: its threads each hold
    // a handle already, and a log may run under a small descriptor limit.
    // A failed flush must surface on the handle that wrote the bytes (ADR 0004). At most two
    // files have unflushed bytes at once: the newest segment, and the segment being sealed. The
    // handle kept longest makes room for a third file. At a roll it belongs to the segment sealed
    // before, where the least recently used one could be the segment that the sealer writes next.
    // The locks cover only the handle lookups, so a read never waits for a flush.
    // Reads are positioned and leave the file cursor alone. Only one thread at a time moves a
    // file's cursor: `open` during recovery, then the writer thread or the sealer.
    fn with_written<T>(
        &self,
        path: &Path,
        f: impl FnOnce(&File) -> io::Result<T>,
    ) -> io::Result<T> {
        let file = {
            let mut written = self.written.lock().unwrap();
            match find_handle(&written, path) {
                Some(file) => file,
                None => {
                    let file = Arc::new(OpenOptions::new().read(true).write(true).open(path)?);
                    keep_handle(&mut written, WRITE_HANDLES, path.to_owned(), file.clone());
                    file
                }
            }
        };
        f(&file)
    }
    fn with_readable<T>(
        &self,
        path: &Path,
        keep: bool,
        f: impl FnOnce(&File) -> io::Result<T>,
    ) -> io::Result<T> {
        let written = find_handle(&self.written.lock().unwrap(), path);
        match written {
            Some(file) => f(&file),
            None if keep => {
                let file = self.readable(path)?;
                f(&file)
            }
            None => f(&File::open(path)?),
        }
    }
    fn readable(&self, path: &Path) -> io::Result<Arc<File>> {
        {
            let mut read = self.read.lock().unwrap();
            if let Some(at) = read.iter().position(|(kept, _)| kept == path) {
                let kept = read.remove(at);
                read.push(kept);
                return Ok(read[read.len() - 1].1.clone());
            }
        }
        // Opened outside the lock, so that one reader's open never holds up another's read. A
        // reader that opened the path before a concurrent remove would keep the removed file's
        // handle. Only recovery removes a file, before any lookup; a removal beside reads would
        // need `Create` to drop the handle too.
        let file = Arc::new(File::open(path)?);
        let mut read = self.read.lock().unwrap();
        keep_handle(&mut read, READ_HANDLES, path.to_owned(), file.clone());
        Ok(file)
    }
}
struct Guard(File);
impl Lock for Guard {}
impl Drop for Guard {
    fn drop(&mut self) {
        let _ = self.0.unlock();
    }
}
impl Storage for Real {
    fn call(&self, call: Call) -> io::Result<Value> {
        let path = call.path;
        match call.op {
            Op::CreateDir => fs::create_dir(path)?,
            Op::Create => {
                let file = OpenOptions::new()
                    .read(true)
                    .write(true)
                    .create_new(true)
                    .open(&path)?;
                let mut written = self.written.lock().unwrap();
                keep_handle(&mut written, WRITE_HANDLES, path, Arc::new(file));
            }
            Op::Open => {
                return self.with_readable(&path, false, |file| {
                    Ok(Value::Length(file.metadata()?.len()))
                });
            }
            Op::Append(bytes) => self.with_written(&path, |mut file| {
                file.seek(SeekFrom::End(0))?;
                file.write_all(&bytes)
            })?,
            Op::Write(pos, bytes) => self.with_written(&path, |mut file| {
                file.seek(SeekFrom::Start(pos))?;
                file.write_all(&bytes)
            })?,
            Op::Read(pos, len) => {
                let keep = matches!(call.purpose, Purpose::Lookup | Purpose::KeyIndex);
                return self.with_readable(&path, keep, |file| {
                    let mut bytes = vec![0; len];
                    let mut used = 0;
                    while used < len {
                        let n = file.read_at(&mut bytes[used..], pos + used as u64)?;
                        if n == 0 {
                            break;
                        }
                        used += n;
                    }
                    bytes.truncate(used);
                    Ok(Value::Bytes(bytes))
                });
            }
            Op::SyncData => self.with_written(&path, |file| file.sync_data())?,
            Op::SyncAll => self.with_written(&path, |file| file.sync_all())?,
            Op::SyncDir => File::open(path)?.sync_all()?,
            Op::Truncate(len) => self.with_written(&path, |file| file.set_len(len))?,
            Op::Remove => {
                fs::remove_file(&path)?;
                // A kept handle would go on using the removed file under a reused name.
                for handles in [&self.written, &self.read] {
                    handles.lock().unwrap().retain(|(kept, _)| *kept != path);
                }
            }
            Op::List => {
                let mut names = fs::read_dir(path)?
                    .map(|entry| entry.map(|e| PathBuf::from(e.file_name())))
                    .collect::<io::Result<Vec<_>>>()?;
                names.sort();
                return Ok(Value::Names(names));
            }
            Op::Random(len) => {
                let mut bytes = vec![0; len];
                File::open("/dev/urandom")?.read_exact(&mut bytes)?;
                return Ok(Value::Bytes(bytes));
            }
        }
        Ok(Value::Unit)
    }
    fn lock(&self, path: &Path) -> io::Result<Box<dyn Lock>> {
        let file = OpenOptions::new().read(true).write(true).open(path)?;
        file.try_lock().map_err(|e| match e {
            std::fs::TryLockError::WouldBlock => io::Error::from(io::ErrorKind::WouldBlock),
            std::fs::TryLockError::Error(e) => e,
        })?;
        Ok(Box::new(Guard(file)))
    }
}
