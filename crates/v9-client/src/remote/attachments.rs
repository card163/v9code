//! Only explicit composer selections may cause local reads. Never resolve paths in peer text.
use base64::{engine::general_purpose::STANDARD, Engine};
use serde::{Deserialize, Serialize};
use std::{
    io::Read,
    path::{Path, PathBuf},
};

const SINGLE: usize = 10 << 20;
const TOTAL: usize = 16 << 20;
const COUNT: usize = 16;
const LIMIT: &str = "Up to 16 attachments, 10 MiB each and 16 MiB total";

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Attachment {
    name: Option<String>, // None is a prepared composer PNG
    data: String,
}

fn valid(name: &str) -> bool {
    !matches!(name, "" | "." | "..")
        && name.len() <= 255
        && !name.contains(['/', '\\', ':'])
        && !name.chars().any(char::is_control)
}

impl Attachment {
    pub fn file(path: &Path) -> Result<Self, String> {
        let name = path
            .file_name()
            .and_then(|s| s.to_str())
            .filter(|s| valid(s))
            .ok_or("Invalid attachment name")?;
        let meta = path.metadata().map_err(|e| e.to_string())?;
        if !meta.is_file() {
            return Err("Select individual files".into());
        }
        if meta.len() > SINGLE as u64 {
            return Err(LIMIT.into());
        }
        let mut bytes = Vec::new();
        std::fs::File::open(path)
            .and_then(|f| f.take(SINGLE as u64 + 1).read_to_end(&mut bytes))
            .map_err(|e| e.to_string())?;
        if bytes.len() > SINGLE {
            return Err(LIMIT.into());
        }
        Ok(Self {
            name: Some(name.into()),
            data: STANDARD.encode(bytes),
        })
    }

    pub fn image(data: String) -> Self {
        Self { name: None, data }
    }
}

#[derive(Default)]
pub struct Batch(Vec<Attachment>);

impl Batch {
    pub fn add(&mut self, item: Attachment) -> Result<(), String> {
        self.0.push(item);
        check(&self.0)
    }

    pub fn finish(self) -> Vec<Attachment> {
        self.0
    }
}

pub fn check(items: &[Attachment]) -> Result<(), String> {
    if items.is_empty() || items.len() > COUNT {
        return Err(LIMIT.into());
    }
    let mut total = 0;
    for item in items {
        let len = item.data.trim_end_matches('=').len() * 3 / 4;
        total += len;
        if len > SINGLE || total > TOTAL {
            return Err(LIMIT.into());
        }
    }
    Ok(())
}

#[derive(Debug)]
pub struct Received {
    pub dir: tempfile::TempDir,
    pub files: Vec<PathBuf>,
    pub images: Vec<PathBuf>,
}

pub fn receive(items: Vec<Attachment>) -> Result<Received, String> {
    check(&items)?;
    unpack(items)
}

fn unpack(items: Vec<Attachment>) -> Result<Received, String> {
    let dir = tempfile::Builder::new()
        .prefix("v9-incoming-")
        .tempdir()
        .map_err(|e| e.to_string())?;
    let mut result = Received {
        dir,
        files: vec![],
        images: vec![],
    };
    for (i, item) in items.into_iter().enumerate() {
        let name = item.name.as_deref().unwrap_or("image.png");
        if !valid(name) {
            return Err("Invalid attachment name".into());
        }
        let bytes = STANDARD.decode(item.data).map_err(|e| e.to_string())?;
        let parent = result.dir.path().join(i.to_string());
        std::fs::create_dir(&parent).map_err(|e| e.to_string())?;
        let path = parent.join(name);
        if item.name.is_none() {
            let reader = image::ImageReader::with_format(
                std::io::Cursor::new(&bytes),
                image::ImageFormat::Png,
            );
            let (w, h) = reader.into_dimensions().map_err(|e| e.to_string())?;
            if w > 2000 || h > 2000 {
                return Err(LIMIT.into());
            }
            result.images.push(path.clone());
        } else {
            result.files.push(path.clone());
        }
        std::fs::write(path, bytes).map_err(|e| e.to_string())?;
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn duplicate_names_and_cleanup() {
        let item = Attachment {
            name: Some("资料.pdf".into()),
            data: STANDARD.encode([0, 255]),
        };
        let r = receive(vec![item.clone(), item]).unwrap();
        assert_ne!(r.files[0], r.files[1]);
        let file = r.files[0].clone();
        assert_eq!(std::fs::read(&file).unwrap(), [0, 255]);
        drop(r);
        assert!(!file.exists());
    }

    #[test]
    fn rejects_bad_batches() {
        for s in ["../a", "/a", "..", "a\\b", "a:b", "x\ny"] {
            assert!(receive(vec![Attachment {
                name: Some(s.into()),
                data: String::new()
            }])
            .is_err());
        }
        assert!(receive(vec![Attachment::image("bad".into())]).is_err());
        assert!(check(&vec![Attachment::image(String::new()); COUNT + 1]).is_err());
    }
}

const CHUNK: usize = 512 * 1024;
const LARGE_LIMIT: &str = "Up to 16 attachments, 1 GiB per file and 2 GiB total";
use super::proto::ToHost;
use std::{fs::File, io::Write, time::Instant};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Manifest {
    pub thread: String,
    pub text: String,
    files: Vec<(String, u64)>,
    images: Vec<Attachment>,
}

impl Manifest {
    fn validate(&self) -> Result<u64, String> {
        if self.files.is_empty()
            || self.files.len() + self.images.len() > COUNT
            || self.text.len() > super::proto::MAX_TEXT
        {
            return Err(LARGE_LIMIT.into());
        }
        if !self.images.is_empty() {
            check(&self.images)?;
        }
        let mut total = 0;
        for (name, len) in &self.files {
            if !valid(name) || *len > 1 << 30 {
                return Err(LARGE_LIMIT.into());
            }
            total += len;
        }
        if total
            + self
                .images
                .iter()
                .map(|i| (i.data.trim_end_matches('=').len() * 3 / 4) as u64)
                .sum::<u64>()
            > 2 << 30
        {
            return Err(LARGE_LIMIT.into());
        }
        Ok(total)
    }
}

pub const RETENTION: std::time::Duration = std::time::Duration::from_secs(30 * 60);

pub struct Outgoing {
    // Stop-and-wait leaves exactly one request whose acknowledgement can be lost.
    flight: ToHost,
    pub resumable: bool,
    pub confirmed: u64,
    pub retry_at: Instant,
    pub attempts: u32,
    pub connecting: bool,
    pub thread: String,
    pub id: String,
    files: std::collections::VecDeque<(std::io::Take<File>, u64, Option<std::time::SystemTime>)>,
    pub sent: u64,
    pub total: u64,
    pub touched: Instant,
}

impl Outgoing {
    pub fn start(
        thread: String,
        text: String,
        paths: &[PathBuf],
        images: Vec<Attachment>,
    ) -> Result<(Self, ToHost), String> {
        let mut spec = Manifest {
            thread,
            text,
            files: vec![],
            images,
        };
        let mut files = std::collections::VecDeque::new();
        if paths.len() + spec.images.len() > COUNT {
            return Err(LARGE_LIMIT.into());
        }
        for path in paths {
            let name = path
                .file_name()
                .and_then(|s| s.to_str())
                .filter(|n| valid(n))
                .ok_or("Invalid attachment name")?;
            if !path.is_file() {
                return Err("Select individual files".into());
            }
            let file = File::open(path).map_err(|e| e.to_string())?;
            let meta = file.metadata().map_err(|e| e.to_string())?;
            let len = meta.len();
            spec.files.push((name.into(), len));
            files.push_back((file.take(len), len, meta.modified().ok()));
        }
        let total = spec.validate()?;
        let id = uuid::Uuid::new_v4().to_string();
        let target = spec.thread.clone();
        let msg = ToHost::StartFiles {
            id: id.clone(),
            spec,
        };
        Ok((
            Self {
                id,
                flight: msg.clone(),
                thread: target,
                resumable: false,
                confirmed: 0,
                retry_at: Instant::now(),
                attempts: 0,
                connecting: false,
                files,
                total,
                sent: 0,
                touched: Instant::now(),
            },
            msg,
        ))
    }

    pub fn resume(&self) -> ToHost {
        match &self.flight {
            ToHost::StartFiles { .. } => self.flight.clone(),
            _ => ToHost::ResumeFiles {
                id: self.id.clone(),
            },
        }
    }

    pub fn next(&mut self, offset: u64) -> Result<ToHost, String> {
        if let ToHost::FileBlock {
            offset: previous, ..
        } = &self.flight
        {
            if *previous == offset {
                return Ok(self.flight.clone());
            }
        }
        if offset != self.sent {
            return Err("Invalid file offset".into());
        }
        self.confirmed = offset;
        self.attempts = 0;
        self.touched = Instant::now();
        let mut buf = vec![0; CHUNK.min((self.total - offset) as usize)];
        let mut rest = &mut buf[..];
        while !rest.is_empty() {
            let (f, len, modified) = self.files.front_mut().ok_or("Missing file")?;
            let meta = f.get_ref().metadata().map_err(|e| e.to_string())?;
            if meta.len() != *len || meta.modified().ok() != *modified {
                return Err("Source file changed during transfer".into());
            }
            let n = rest.len().min(f.limit() as usize);
            f.read_exact(&mut rest[..n]).map_err(|e| e.to_string())?;
            rest = &mut rest[n..];
            if f.limit() == 0 {
                self.files.pop_front();
            }
        }
        self.sent += buf.len() as u64;
        self.flight = ToHost::FileBlock {
            id: self.id.clone(),
            offset,
            data: STANDARD.encode(buf),
        };
        Ok(self.flight.clone())
    }
}

#[derive(Debug)]
pub struct Staged(pub Received);
impl PartialEq for Staged {
    fn eq(&self, other: &Self) -> bool {
        self.0.dir.path() == other.0.dir.path()
    }
}
pub struct Incoming {
    pub id: String,
    pub thread: String,
    pub text: String,
    pub received: Received,
    files: std::collections::VecDeque<(File, u64)>,
    pub offset: u64,
    pub total: u64,
    pub touched: Instant,
}

impl Incoming {
    pub fn start(id: String, spec: Manifest) -> Result<Self, String> {
        let total = spec.validate()?;
        let mut received = unpack(spec.images)?;
        let mut files = std::collections::VecDeque::new();
        for (i, (name, len)) in spec.files.into_iter().enumerate() {
            let parent = received.dir.path().join(format!("file-{i}"));
            std::fs::create_dir(&parent).map_err(|e| e.to_string())?;
            let path = parent.join(name);
            let file = File::create_new(&path).map_err(|e| e.to_string())?;
            received.files.push(path);
            if len > 0 {
                files.push_back((file, len));
            }
        }
        Ok(Self {
            id,
            thread: spec.thread,
            text: spec.text,
            received,
            files,
            offset: 0,
            total,
            touched: Instant::now(),
        })
    }

    pub fn push(&mut self, offset: u64, data: String) -> Result<(), String> {
        if offset != self.offset || data.len() > CHUNK.div_ceil(3) * 4 {
            return Err("Invalid file block".into());
        }
        let bytes = STANDARD.decode(data).map_err(|e| e.to_string())?;
        if bytes.len() != CHUNK.min((self.total - offset) as usize) {
            return Err("Invalid file length".into());
        }
        let mut rest = &bytes[..];
        while !rest.is_empty() {
            let (file, left) = self.files.front_mut().ok_or("Unexpected file block")?;
            let n = rest.len().min(*left as usize);
            file.write_all(&rest[..n]).map_err(|e| e.to_string())?;
            *left -= n as u64;
            rest = &rest[n..];
            if *left == 0 {
                self.files.pop_front();
            }
        }
        self.offset += bytes.len() as u64;
        self.touched = Instant::now();
        Ok(())
    }
}

#[cfg(test)]
mod resume_tests {
    use super::*;

    #[test]
    fn only_the_unconfirmed_block_can_be_replayed() {
        let file = tempfile::NamedTempFile::new().unwrap();
        std::fs::write(file.path(), vec![1; CHUNK + 17]).unwrap();
        let (mut u, start) =
            Outgoing::start("t".into(), "go".into(), &[file.path().into()], vec![]).unwrap();
        assert_eq!(u.resume(), start);
        let first = u.next(0).unwrap();
        assert_eq!(u.next(0).unwrap(), first);
        assert_eq!(u.sent, CHUNK as u64);
        assert!(u.next(1).is_err());
        std::fs::write(file.path(), b"modified").unwrap();
        assert_eq!(
            u.next(CHUNK as u64).unwrap_err(),
            "Source file changed during transfer"
        );
    }
}
