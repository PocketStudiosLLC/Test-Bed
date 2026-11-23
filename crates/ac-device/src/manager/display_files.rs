//! Files over monitor mode's control link (phone app 0.11.2+, told by `"files":
//! true` in "start"): the phone sends files to this PC's Downloads, and
//! browses this PC's folders to take files back. The bytes go base64 in JSON
//! chunks, so the link needs nothing new.
//!
//! Phone to PC: `file_begin {id, name, size}`, `file_data {id, data}`…,
//! `file_end {id}` (or `file_cancel {id}`), answered by `file_saved {id, name,
//! path}` or `file_failed {id, name, error}`. `list_files {id, dir, name}` is
//! answered by `listing {id, listing}` or `listing {id, error}`. `take_file
//! {id, dir, name}` is answered by `take_begin {id, name, size}`, `take_data
//! {id, data}`…, `take_end {id}`, or `take_failed {id, name, error}`.

use std::collections::HashMap;
use std::path::PathBuf;

use base64::Engine;
use base64::engine::general_purpose::STANDARD as B64;
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::mpsc;

/// Raw bytes per chunk: about 170 KiB of JSON, well under the 1 MiB cap, and
/// short enough on the wire not to hold up touches for long.
const CHUNK: usize = 128 * 1024;
/// Chunks of files going to the phone that may wait for the link.
pub const QUEUE: usize = 4;

struct Incoming {
    file: tokio::fs::File,
    part: PathBuf,
    name: String,
}

/// One link's files on their way in.
#[derive(Default)]
pub struct Files {
    incoming: HashMap<u64, Incoming>,
}

impl Drop for Files {
    /// A link that closed mid-file leaves no half files behind.
    fn drop(&mut self) {
        for (_, inc) in self.incoming.drain() {
            let _ = std::fs::remove_file(&inc.part);
        }
    }
}

impl Files {
    /// Handles `v` if it is about files, returning the answers to send; `None`
    /// for any other message. Files going to the phone are queued on `out`.
    pub async fn handle(&mut self, v: &Value, out: &mpsc::Sender<Value>) -> Option<Vec<Value>> {
        let op = v.get("op").and_then(Value::as_str)?;
        let id = v.get("id").and_then(Value::as_u64).unwrap_or(0);
        let text = |k: &str| v.get(k).and_then(Value::as_str).unwrap_or("").to_owned();
        let replies = match op {
            "file_begin" => self.begin(id, &text("name")).await.err().map(|e| failed(id, &text("name"), &e)).into_iter().collect(),
            "file_data" => {
                let r = match self.incoming.get_mut(&id) {
                    None => return Some(Vec::new()), // already failed
                    Some(inc) => match B64.decode(text("data")) {
                        Ok(bytes) => inc.file.write_all(&bytes).await.map_err(|e| format!("couldn't write it: {e}")),
                        Err(e) => Err(format!("damaged on the way: {e}")),
                    },
                };
                match r {
                    Ok(()) => Vec::new(),
                    Err(e) => vec![self.drop_incoming(id, &e)],
                }
            }
            "file_end" => match self.incoming.remove(&id) {
                None => Vec::new(),
                Some(inc) => vec![finish(id, inc).await],
            },
            "file_cancel" => {
                if let Some(inc) = self.incoming.remove(&id) {
                    let _ = tokio::fs::remove_file(&inc.part).await;
                }
                Vec::new()
            }
            "list_files" => {
                let (dir, name) = (text("dir"), v.get("name").and_then(Value::as_str).map(str::to_owned));
                let listed = tokio::task::spawn_blocking(move || ac_remote::files::list_dir(&dir, name.as_deref())).await;
                vec![match listed {
                    Ok(Ok(l)) => json!({ "op": "listing", "id": id, "listing": l }),
                    Ok(Err(e)) => json!({ "op": "listing", "id": id, "error": format!("{e:#}") }),
                    Err(e) => json!({ "op": "listing", "id": id, "error": e.to_string() }),
                }]
            }
            "take_file" => {
                tokio::spawn(take(id, text("dir"), text("name"), out.clone()));
                Vec::new()
            }
            _ => return None,
        };
        Some(replies)
    }

    async fn begin(&mut self, id: u64, name: &str) -> Result<(), String> {
        let name = ac_remote::files::safe_name(name);
        let dir = ac_remote::files::downloads_dir();
        tokio::fs::create_dir_all(&dir).await.map_err(|e| format!("can't make {}: {e}", dir.display()))?;
        let part = dir.join(format!(".{name}.{id}.part"));
        let file = tokio::fs::File::create(&part).await.map_err(|e| format!("can't write to {}: {e}", dir.display()))?;
        if let Some(old) = self.incoming.insert(id, Incoming { file, part, name }) {
            let _ = std::fs::remove_file(&old.part);
        }
        Ok(())
    }

    fn drop_incoming(&mut self, id: u64, error: &str) -> Value {
        let name = match self.incoming.remove(&id) {
            Some(inc) => {
                let _ = std::fs::remove_file(&inc.part);
                inc.name
            }
            None => String::new(),
        };
        failed(id, &name, error)
    }
}

fn failed(id: u64, name: &str, error: &str) -> Value {
    json!({ "op": "file_failed", "id": id, "name": name, "error": error })
}

/// Moves a complete file to its name in Downloads.
async fn finish(id: u64, mut inc: Incoming) -> Value {
    if let Err(e) = inc.file.flush().await {
        let _ = tokio::fs::remove_file(&inc.part).await;
        return failed(id, &inc.name, &format!("couldn't write it: {e}"));
    }
    drop(inc.file);
    let dir = inc.part.parent().map(PathBuf::from).unwrap_or_default();
    let dest = ac_remote::files::unique_path(&dir, &inc.name);
    match tokio::fs::rename(&inc.part, &dest).await {
        Ok(()) => json!({ "op": "file_saved", "id": id, "name": inc.name, "path": dest.display().to_string() }),
        Err(e) => {
            let _ = tokio::fs::remove_file(&inc.part).await;
            failed(id, &inc.name, &format!("couldn't save it: {e}"))
        }
    }
}

/// Sends file `name` of folder `dir` to the phone, a chunk at a time.
async fn take(id: u64, dir: String, name: String, out: mpsc::Sender<Value>) {
    let sent = async {
        let path = ac_remote::files::resolve(&dir, Some(&name)).map_err(|e| format!("{e:#}"))?;
        let mut f = tokio::fs::File::open(&path).await.map_err(|e| format!("can't open it: {e}"))?;
        let meta = f.metadata().await.map_err(|e| e.to_string())?;
        if !meta.is_file() {
            return Err("only files can be received".to_owned());
        }
        let closed = |_| "the phone went away".to_owned();
        out.send(json!({ "op": "take_begin", "id": id, "name": name, "size": meta.len() })).await.map_err(closed)?;
        let mut buf = vec![0u8; CHUNK];
        loop {
            let n = f.read(&mut buf).await.map_err(|e| format!("couldn't read it: {e}"))?;
            if n == 0 {
                break;
            }
            out.send(json!({ "op": "take_data", "id": id, "data": B64.encode(&buf[..n]) })).await.map_err(closed)?;
        }
        out.send(json!({ "op": "take_end", "id": id })).await.map_err(closed)
    }
    .await;
    if let Err(error) = sent {
        let _ = out.send(json!({ "op": "take_failed", "id": id, "name": name, "error": error })).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn other_messages_are_left_alone() {
        let (tx, _rx) = mpsc::channel(QUEUE);
        let mut f = Files::default();
        assert!(f.handle(&json!({ "op": "touch" }), &tx).await.is_none());
        // Data for a file that isn't coming in is dropped quietly.
        assert_eq!(f.handle(&json!({ "op": "file_data", "id": 9, "data": "AA==" }), &tx).await, Some(Vec::new()));
    }

    #[tokio::test]
    async fn a_missing_file_is_refused() {
        let (tx, mut rx) = mpsc::channel(QUEUE);
        let mut f = Files::default();
        let dir = if cfg!(windows) { r"C:\" } else { "/" };
        f.handle(&json!({ "op": "take_file", "id": 3, "dir": dir, "name": "no such file here" }), &tx).await;
        let got = rx.recv().await.unwrap();
        assert_eq!(got["op"], "take_failed");
        assert_eq!(got["id"], 3);
    }
}
