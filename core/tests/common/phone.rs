//! A stand-in for the iPhone: Apple's file service, over a folder on this computer.

use loadin_core::add::Connect;
use loadin_core::phone::Phone;
use loadin_core::trouble::Result;
use std::collections::HashMap;
use std::io::{Read as _, Seek as _, Write as _};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _, DuplexStream};

const MAGIC: u64 = 0x4141_504c_3641_4643;

/// What the stand-in did and should do.
#[derive(Default)]
pub struct Script {
    /// Every request, as `rename a b`.
    pub requests: Vec<String>,
    /// Hang up at this request (counted from 0)…
    pub drop_at: Option<usize>,
    /// …after having carried it out.
    pub drop_after_doing: bool,
    /// Called before each request is carried out.
    pub before: Option<Box<dyn FnMut(&str) + Send>>,
    /// Carry this request out, then never answer or be there again.
    pub gone_after: Option<String>,
    gone: bool,
    /// Requests starting with this are refused.
    pub refuse: Option<String>,
    /// Whether to refuse putting a file in the place of another.
    pub strict: bool,
    pub free_space: Option<u64>,
    pub connections: usize,
    pub restarts: usize,
}

#[derive(Clone)]
pub struct FakePhone {
    pub root: PathBuf,
    pub script: Arc<Mutex<Script>>,
}

impl FakePhone {
    pub fn new(root: &Path) -> Self {
        Self { root: root.to_path_buf(), script: Arc::default() }
    }
}

impl Connect for FakePhone {
    async fn connect(&mut self) -> Result<Phone> {
        {
            let mut script = self.script.lock().unwrap();
            script.connections += 1;
            if script.gone && script.gone_after.is_some() {
                return Err(loadin_core::trouble::Trouble::new(loadin_core::trouble::Kind::Lost, "gone"));
            }
            script.gone = false;
        }
        let (ours, theirs) = tokio::io::duplex(1 << 20);
        let phone = self.clone();
        tokio::spawn(async move { phone.serve(theirs).await });
        let device = idevice::Idevice::new(Box::new(ours), "test");
        Ok(Phone::new(idevice::services::afc::AfcClient::new(device)))
    }

    async fn restart(&mut self) -> Result<()> {
        self.script.lock().unwrap().restarts += 1;
        Ok(())
    }
}

enum Answer {
    Status(u64),
    Data(Vec<u8>),
    Opened(u64),
}

impl FakePhone {
    async fn serve(self, mut stream: DuplexStream) {
        let mut open: HashMap<u64, std::fs::File> = HashMap::new();
        let mut next = 1;
        loop {
            let mut head = [0u64; 5];
            for word in &mut head {
                match stream.read_u64_le().await {
                    Ok(value) => *word = value,
                    Err(_) => return,
                }
            }
            let [magic, entire, header_len, number, op] = head;
            assert_eq!(magic, MAGIC);
            let mut header = vec![0; header_len as usize - 40];
            let mut data = vec![0; (entire - header_len) as usize];
            stream.read_exact(&mut header).await.unwrap();
            stream.read_exact(&mut data).await.unwrap();

            let request = describe(op, &header);
            let (hang_up, do_it) = {
                let mut script = self.script.lock().unwrap();
                if let Some(before) = &mut script.before {
                    before(&request);
                }
                let gone = script.gone_after.as_deref() == Some(&request);
                script.gone |= gone;
                let hang_up = gone || script.drop_at == Some(script.requests.len());
                script.requests.push(request.clone());
                (hang_up, !hang_up || gone || script.drop_after_doing)
            };
            let refused = self.script.lock().unwrap().refuse.as_ref().is_some_and(|r| request.starts_with(r.as_str()));
            let answer = if refused {
                Answer::Status(10)
            } else if do_it {
                self.carry_out(op, &header, &data, &mut open, &mut next)
            } else {
                Answer::Status(0)
            };
            if hang_up {
                return;
            }
            let (op, header, data) = match answer {
                Answer::Status(code) => (1, code.to_le_bytes().to_vec(), vec![]),
                Answer::Data(data) => (2, vec![], data),
                Answer::Opened(id) => (0x0e, id.to_le_bytes().to_vec(), vec![]),
            };
            let header_len = 40 + header.len() as u64;
            for word in [MAGIC, header_len + data.len() as u64, header_len, number, op] {
                stream.write_u64_le(word).await.unwrap();
            }
            stream.write_all(&header).await.unwrap();
            if stream.write_all(&data).await.is_err() {
                return;
            }
        }
    }

    fn carry_out(&self, op: u64, header: &[u8], data: &[u8], open: &mut HashMap<u64, std::fs::File>, next: &mut u64) -> Answer {
        let status = |result: std::io::Result<()>| {
            Answer::Status(match result {
                Ok(()) => 0,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => 8,
                Err(_) => 20,
            })
        };
        let id = || u64::from_le_bytes(header[..8].try_into().unwrap());
        let path = |bytes: &[u8]| self.root.join(std::str::from_utf8(bytes).unwrap().trim_end_matches('\0').trim_start_matches('/'));
        match op {
            0x08 => {
                let path = path(header);
                status(if path.is_dir() { std::fs::remove_dir(path) } else { std::fs::remove_file(path) })
            }
            // Only the last folder: iOS might be as strict.
            0x09 => status(std::fs::create_dir(path(header))),
            0x0a => match std::fs::metadata(path(header)) {
                Ok(info) => {
                    use std::os::unix::fs::MetadataExt as _;
                    let time = info.mtime() * 1_000_000_000 + info.mtime_nsec();
                    let kind = if info.is_dir() { "S_IFDIR" } else { "S_IFREG" };
                    Answer::Data(format!("st_size\0{}\0st_blocks\0{}\0st_nlink\x001\0st_ifmt\0{kind}\0st_mtime\0{time}\0st_birthtime\0{time}\0", info.len(), info.blocks()).into_bytes())
                }
                Err(_) => Answer::Status(8),
            },
            0x0b => {
                let free = self.script.lock().unwrap().free_space.unwrap_or(50_000_000_000);
                Answer::Data(format!("Model\0iPhone\0FSTotalBytes\x00128000000000\0FSFreeBytes\0{free}\0FSBlockSize\x004096\0").into_bytes())
            }
            0x0d => {
                let mode = id();
                let path = path(&header[8..]);
                let file = match mode {
                    1 => std::fs::File::open(path),
                    3 => std::fs::File::create(path),
                    _ => panic!("mode {mode}"),
                };
                match file {
                    Ok(file) => {
                        *next += 1;
                        open.insert(*next, file);
                        Answer::Opened(*next)
                    }
                    Err(e) => status(Err(e)),
                }
            }
            0x0f => {
                let n = u64::from_le_bytes(header[8..16].try_into().unwrap());
                let mut data = vec![];
                open.get_mut(&id()).unwrap().take(n).read_to_end(&mut data).unwrap();
                Answer::Data(data)
            }
            0x10 => status(open.get_mut(&id()).unwrap().write_all(data)),
            0x11 => status(open.get_mut(&id()).unwrap().seek(std::io::SeekFrom::Start(0)).map(|_| ())),
            0x14 => {
                open.remove(&id()).unwrap();
                Answer::Status(0)
            }
            0x18 => {
                let mut paths = header.split(|b| *b == 0);
                let (from, to) = (path(paths.next().unwrap()), path(paths.next().unwrap()));
                if to.exists() && self.script.lock().unwrap().strict {
                    return Answer::Status(16);
                }
                status(std::fs::rename(from, to))
            }
            _ => panic!("operation {op:#x}"),
        }
    }
}

/// Every path has to start at the top, as on a real phone.
fn describe(op: u64, header: &[u8]) -> String {
    let text = |bytes: &[u8]| {
        let text = String::from_utf8_lossy(bytes);
        let paths: Vec<&str> = text.trim_end_matches('\0').split('\0').map(|path| path.strip_prefix('/').unwrap()).collect();
        paths.join(" ")
    };
    match op {
        0x08 => format!("remove {}", text(header)),
        0x09 => format!("folder {}", text(header)),
        0x0a => format!("look {}", text(header)),
        0x0b => "storage".into(),
        0x0d => format!("{} {}", if header[0] == 1 { "open" } else { "create" }, text(&header[8..])),
        0x0f => "read".into(),
        0x10 => "write".into(),
        0x14 => "close".into(),
        0x18 => format!("rename {}", text(header)),
        _ => format!("{op:#x}"),
    }
}
