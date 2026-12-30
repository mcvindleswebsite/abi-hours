//! The phone's media folder, `/var/mobile/Media`, over Apple's file service (AFC). Paths are
//! relative to it, without a slash in front.

use std::io::{Read as _, Write as _};
use std::path::Path;
use std::time::Duration;

use idevice::IdeviceError;
use idevice::afc::errors::AfcError;
use idevice::afc::opcode::AfcOpcode;
use idevice::afc::packet::AfcPacket;
use idevice::services::afc::AfcClient;

use crate::trouble::{Kind, Result, Trouble};

/// How long one step may take before the connection counts as lost.
const PATIENCE: Duration = Duration::from_secs(30);
/// Read and written at a time.
const CHUNK: usize = 512 * 1024;

const READ: u64 = 1;
const WRITE: u64 = 3;

pub struct Phone {
    files: AfcClient,
}

/// Tells whether a file changed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Stamp {
    pub size: u64,
    modified: String,
}

impl Phone {
    pub fn new(files: AfcClient) -> Self {
        Self { files }
    }

    async fn ask(&mut self, what: &str, op: AfcOpcode, header: Vec<u8>, data: Vec<u8>) -> Result<AfcPacket> {
        match tokio::time::timeout(PATIENCE, self.files.send_op(op, header, data)).await {
            Ok(Ok(answer)) => Ok(answer),
            Ok(Err(e)) => Err(trouble(what, e)),
            Err(_) => Err(Trouble::new(Kind::Lost, format!("Your iPhone stopped answering ({what})."))),
        }
    }

    /// `None` if there's no such file.
    pub async fn stamp(&mut self, path: &str) -> Result<Option<Stamp>> {
        let info = match tokio::time::timeout(PATIENCE, self.files.get_file_info_raw(format!("/{path}"))).await {
            Ok(Ok(info)) => info,
            Ok(Err(IdeviceError::Afc(AfcError::ObjectNotFound))) => return Ok(None),
            Ok(Err(e)) => return Err(trouble("look at a file", e)),
            Err(_) => return Err(Trouble::new(Kind::Lost, "Your iPhone stopped answering (look at a file).")),
        };
        let size = info.get("st_size").and_then(|size| size.parse().ok()).unwrap_or(0);
        Ok(Some(Stamp { size, modified: info.get("st_mtime").cloned().unwrap_or_default() }))
    }

    /// Free space, in bytes.
    pub async fn free_space(&mut self) -> Result<Option<u64>> {
        match tokio::time::timeout(PATIENCE, self.files.get_device_info_raw()).await {
            Ok(Ok(info)) => Ok(info.get("FSFreeBytes").and_then(|free| free.parse().ok())),
            Ok(Err(e)) => Err(trouble("check storage", e)),
            Err(_) => Err(Trouble::new(Kind::Lost, "Your iPhone stopped answering (check storage).")),
        }
    }

    async fn open(&mut self, path: &str, mode: u64) -> Result<u64> {
        let header = [&mode.to_le_bytes()[..], b"/", path.as_bytes()].concat();
        let answer = self.ask("open a file", AfcOpcode::FileOpen, header, vec![]).await?;
        match answer.header_payload.first_chunk::<8>() {
            Some(id) => Ok(u64::from_le_bytes(*id)),
            None => Err(Trouble::new(Kind::Lost, "Your iPhone sent a garbled answer.")),
        }
    }

    async fn close(&mut self, file: u64) -> Result<()> {
        self.ask("close a file", AfcOpcode::FileClose, file.to_le_bytes().to_vec(), vec![]).await?;
        Ok(())
    }

    /// Copies a file off the phone. `false` if there's no such file.
    pub async fn download(&mut self, path: &str, to: &Path, progress: &mut (dyn FnMut(u64) + Send)) -> Result<bool> {
        let file = match self.open(path, READ).await {
            Ok(file) => file,
            Err(e) if e.kind == Kind::Other && self.stamp(path).await?.is_none() => return Ok(false),
            Err(e) => return Err(e),
        };
        let mut out = std::fs::File::create(to)?;
        loop {
            let header = [file.to_le_bytes(), (CHUNK as u64).to_le_bytes()].concat();
            let data = self.ask("read a file", AfcOpcode::Read, header, vec![]).await?.payload;
            if data.is_empty() {
                break;
            }
            out.write_all(&data)?;
            progress(data.len() as u64);
        }
        self.close(file).await?;
        Ok(true)
    }

    /// Copies a file to the phone, replacing what's there. `progress` gets the bytes since the last
    /// time, and says whether to go on.
    pub async fn upload(&mut self, from: &Path, path: &str, progress: &mut (dyn FnMut(u64) -> bool + Send)) -> Result<()> {
        let mut source = std::fs::File::open(from)?;
        let size = source.metadata()?.len();
        let file = self.open(path, WRITE).await?;
        let mut data = vec![0; CHUNK];
        loop {
            let n = source.read(&mut data)?;
            if n == 0 {
                break;
            }
            self.ask("copy a file", AfcOpcode::Write, file.to_le_bytes().to_vec(), data[..n].to_vec()).await?;
            if !progress(n as u64) {
                self.close(file).await?;
                return Err(Trouble::cancelled());
            }
        }
        self.close(file).await?;
        let there = self.stamp(path).await?.map(|stamp| stamp.size);
        if there != Some(size) {
            return Err(Trouble::new(Kind::Lost, format!("A file arrived with {there:?} of its {size} bytes.")));
        }
        Ok(())
    }

    /// Makes a folder, and those it's in.
    pub async fn make_folder(&mut self, path: &str) -> Result<()> {
        let mut at = 0;
        while at < path.len() {
            at = path[at + 1..].find('/').map_or(path.len(), |next| at + 1 + next);
            if self.stamp(&path[..at]).await?.is_none() {
                self.ask("make a folder", AfcOpcode::MakeDir, format!("/{}", &path[..at]).into(), vec![]).await?;
            }
        }
        Ok(())
    }

    /// Fine if it's already gone.
    pub async fn remove(&mut self, path: &str) -> Result<()> {
        match self.ask("remove a file", AfcOpcode::RemovePath, format!("/{path}").into(), vec![]).await {
            Err(e) if e.kind == Kind::Other && self.stamp(path).await?.is_none() => Ok(()),
            result => result.map(|_| ()),
        }
    }

    /// Whether this can replace a file that's already there is up to the phone.
    pub async fn rename(&mut self, from: &str, to: &str) -> Result<()> {
        self.ask("rename a file", AfcOpcode::RenamePath, format!("/{from}\0/{to}\0").into(), vec![]).await?;
        Ok(())
    }
}

fn trouble(what: &str, e: IdeviceError) -> Trouble {
    match e {
        IdeviceError::Afc(AfcError::NoSpaceLeft) => Trouble::new(Kind::Space, "Your iPhone is out of storage."),
        IdeviceError::Afc(e) => Trouble::other(format!("Your iPhone wouldn't {what} ({e}).")),
        e => Trouble::new(Kind::Lost, format!("The connection dropped ({what}: {e}).")),
    }
}
