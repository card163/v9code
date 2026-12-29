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
    /// Pictures and files that came with the message; their bytes are kept beside the history.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub files: Vec<Attached>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub(super) struct Attached {
    pub name: String,
    pub size: u64,
}

/// A file on the wire: its name and its bytes in base64.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub(super) struct Blob {
    pub name: String,
    pub data: String,
}

pub(super) const MAX_FILES: usize = 6;
pub(super) const MAX_FILE: u64 = 10 << 20;
pub(super) const MAX_TOTAL: u64 = 16 << 20;

#[derive(Serialize, Deserialize, Debug, PartialEq)]
pub(super) enum Packet {
    Text {
        id: String,
        text: String,
        at: u64,
        #[serde(default)]
        files: Vec<Blob>,
    },
    Receipt { id: String, seen: bool },
    Copy {
        peer: u64,
        message: Message,
        #[serde(default)]
        blobs: Vec<Blob>,
    },
}

/// A file name that is safe to keep on disk: no folders, no odd characters.
pub(super) fn clean(name: &str) -> String {
    let base = name.rsplit(['/', '\\']).next().unwrap_or("");
    let s: String = base
        .chars()
        .map(|c| if c.is_control() || ":*?\"<>|".contains(c) { '_' } else { c })
        .take(100)
        .collect();
    let s = s.trim().trim_start_matches('.').to_string();
    if s.is_empty() { "file".into() } else { s }
}

pub(super) fn is_image(name: &str) -> bool {
    let n = name.to_ascii_lowercase();
    [".png", ".jpg", ".jpeg", ".gif", ".webp", ".bmp"].iter().any(|e| n.ends_with(e))
}

impl Packet {
    /// What makes this the same packet when it is sent again (the platform keeps one of each).
    pub fn key(&self) -> String {
        match self {
            Packet::Text { id, .. } => format!("t:{id}"),
            Packet::Receipt { id, seen } => format!("r:{id}:{}", u8::from(*seen)),
            Packet::Copy { message, .. } => format!("c:{}:{}{}", message.id, u8::from(message.delivered), u8::from(message.seen)),
        }
    }
}

impl Message {
    pub fn packet(&self, history: &History) -> Packet {
        if self.mine {
            Packet::Text {
                id: self.id.clone(),
                text: self.text.clone(),
                at: self.at,
                files: history.blobs(self),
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
    fn files_dir(&self) -> PathBuf {
        self.path.with_extension("files")
    }
    /// Where the `index`-th file of a message is kept.
    pub fn file_path(&self, id: &str, index: usize, name: &str) -> PathBuf {
        self.files_dir().join(id).join(format!("{index}-{}", clean(name)))
    }
    /// Decodes and keeps the files of a message; the list of what was kept.
    pub fn store(&self, id: &str, blobs: &[Blob]) -> io::Result<Vec<Attached>> {
        use base64::Engine;
        let bad = |m: &str| io::Error::new(io::ErrorKind::InvalidData, m.to_string());
        if blobs.len() > MAX_FILES {
            return Err(bad("too many files"));
        }
        let mut total = 0;
        let mut out = Vec::new();
        let mut data = Vec::new();
        for b in blobs {
            let bytes = base64::engine::general_purpose::STANDARD
                .decode(&b.data)
                .map_err(|_| bad("bad file data"))?;
            total += bytes.len() as u64;
            if bytes.len() as u64 > MAX_FILE || total > MAX_TOTAL {
                return Err(bad("file too large"));
            }
            out.push(Attached { name: clean(&b.name), size: bytes.len() as u64 });
            data.push(bytes);
        }
        for (i, (a, bytes)) in out.iter().zip(&data).enumerate() {
            let path = self.file_path(id, i, &a.name);
            if let Some(dir) = path.parent() {
                std::fs::create_dir_all(dir)?;
            }
            std::fs::write(path, bytes)?;
        }
        Ok(out)
    }
    /// The files of a message as they go over the wire (those still on disk).
    pub fn blobs(&self, m: &Message) -> Vec<Blob> {
        use base64::Engine;
        m.files
            .iter()
            .enumerate()
            .filter_map(|(i, a)| {
                let bytes = std::fs::read(self.file_path(&m.id, i, &a.name)).ok()?;
                Some(Blob {
                    name: a.name.clone(),
                    data: base64::engine::general_purpose::STANDARD.encode(bytes),
                })
            })
            .collect()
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
