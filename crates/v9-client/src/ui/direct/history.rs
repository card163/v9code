use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    io,
    path::{Path, PathBuf},
};

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub(super) struct Message {
    pub id: String,
    pub mine: bool,
    pub text: String,
    pub at: u64,
    pub delivered: bool,
    pub seen: bool,
}

#[derive(Serialize, Deserialize, Debug, PartialEq)]
pub(super) enum Packet {
    Text { id: String, text: String, at: u64 },
    Receipt { id: String, seen: bool },
    Copy { peer: u64, message: Message },
}

impl Message {
    pub fn packet(&self) -> Packet {
        if self.mine {
            Packet::Text {
                id: self.id.clone(),
                text: self.text.clone(),
                at: self.at,
            }
        } else {
            Packet::Receipt {
                id: self.id.clone(),
                seen: self.seen,
            }
        }
    }
}

#[derive(Default)]
pub(super) struct History {
    pub chats: BTreeMap<u64, Vec<Message>>,
    path: PathBuf,
}

impl History {
    pub fn open(state: &Path, base: &str, user: u64) -> io::Result<Self> {
        use sha2::{Digest, Sha256};
        let namespace = format!("{:x}", Sha256::digest(base.as_bytes()));
        let path = state.with_file_name(format!("private-{namespace}-{user}.json"));
        let chats = match std::fs::read(&path) {
            Ok(bytes) => serde_json::from_slice(&bytes).map_err(io::Error::other)?,
            Err(e) if e.kind() == io::ErrorKind::NotFound => BTreeMap::new(),
            Err(e) => return Err(e),
        };
        Ok(Self { chats, path })
    }
    fn save(&self) -> io::Result<()> {
        use std::io::Write;
        if let Some(dir) = self.path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let tmp = self
            .path
            .with_extension(format!("{}.tmp", uuid::Uuid::new_v4()));
        let mut opts = std::fs::OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        let mut file = opts.open(&tmp)?;
        let result = (|| {
            file.write_all(&serde_json::to_vec(&self.chats).map_err(io::Error::other)?)?;
            file.sync_all()?;
            drop(file);
            std::fs::rename(&tmp, &self.path)
        })();
        if result.is_err() {
            let _ = std::fs::remove_file(tmp);
        }
        result
    }
    pub fn list(&self, peer: u64) -> &[Message] {
        self.chats.get(&peer).map(Vec::as_slice).unwrap_or_default()
    }
    // The durable write precedes the delivery receipt. Duplicates only advance read state.
    pub fn merge(&mut self, peer: u64, mut m: Message) -> io::Result<bool> {
        let rows = self.chats.entry(peer).or_default();
        let old = rows.iter().position(|x| x.id == m.id && x.mine == m.mine);
        let previous = old.map(|i| rows[i].clone());
        let index = if let Some(i) = old {
            let x = &mut rows[i];
            if x.text != m.text || x.at != m.at {
                return Err(io::Error::new(io::ErrorKind::InvalidData, "消息标识冲突"));
            }
            if (!m.seen || x.seen) && (!m.delivered || x.delivered) {
                return Ok(false);
            }
            x.seen |= m.seen;
            x.delivered |= m.delivered;
            i
        } else {
            m.delivered |= m.seen;
            let i = rows.partition_point(|x| x.at <= m.at);
            rows.insert(i, m);
            i
        };
        if let Err(e) = self.save() {
            let rows = self.chats.get_mut(&peer).unwrap();
            if let Some(x) = previous {
                rows[index] = x;
            } else {
                rows.remove(index);
            }
            return Err(e);
        }
        Ok(true)
    }
}
