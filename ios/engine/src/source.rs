//! Seekable byte sources: a local file, or one file on an SMB share.

use anyhow::{Context, Result};
use smb2::FileReader;
use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use tokio::runtime::Handle;

const WINDOW: usize = 256 * 1024;

pub struct LocalFile(File);

impl LocalFile {
    pub fn open(path: &str) -> Result<Self> {
        Ok(Self(File::open(path).with_context(|| format!("open {path}"))?))
    }
}

impl Read for LocalFile {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.0.read(buf)
    }
}

impl Seek for LocalFile {
    fn seek(&mut self, pos: SeekFrom) -> io::Result<u64> {
        self.0.seek(pos)
    }
}

/// Random-access SMB file. Reads are served from a small window so the
/// decoder is not waiting on a network round trip for every tiny probe.
pub struct SmbFile {
    reader: Option<FileReader>,
    handle: Handle,
    size: u64,
    pos: u64,
    window_start: u64,
    window: Vec<u8>,
}

impl SmbFile {
    pub fn new(reader: FileReader, handle: Handle) -> Self {
        let size = reader.size();
        Self {
            reader: Some(reader),
            handle,
            size,
            pos: 0,
            window_start: 0,
            window: Vec::new(),
        }
    }

    fn fill_window(&mut self) -> io::Result<()> {
        if self.pos >= self.size {
            self.window.clear();
            self.window_start = self.pos;
            return Ok(());
        }
        let want = WINDOW.min((self.size - self.pos) as usize) as u64;
        let offset = self.pos;
        let reader = self
            .reader
            .as_ref()
            .ok_or_else(|| io::Error::new(io::ErrorKind::Other, "SMB file closed"))?;
        let data = self
            .handle
            .block_on(reader.read_at(offset, want))
            .map_err(|e| io::Error::new(io::ErrorKind::Other, e.to_string()))?;
        self.window_start = self.pos;
        self.window = data;
        Ok(())
    }
}

impl Read for SmbFile {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() || self.pos >= self.size {
            return Ok(0);
        }
        let window_end = self.window_start + self.window.len() as u64;
        if self.window.is_empty() || self.pos < self.window_start || self.pos >= window_end {
            self.fill_window()?;
        }
        if self.window.is_empty() {
            return Ok(0);
        }
        let offset = (self.pos - self.window_start) as usize;
        let n = buf.len().min(self.window.len() - offset);
        buf[..n].copy_from_slice(&self.window[offset..offset + n]);
        self.pos += n as u64;
        Ok(n)
    }
}

impl Seek for SmbFile {
    fn seek(&mut self, pos: SeekFrom) -> io::Result<u64> {
        let next = match pos {
            SeekFrom::Start(n) => n as i128,
            SeekFrom::End(n) => self.size as i128 + n as i128,
            SeekFrom::Current(n) => self.pos as i128 + n as i128,
        };
        if next < 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "seek before start",
            ));
        }
        self.pos = next as u64;
        Ok(self.pos)
    }
}

impl Drop for SmbFile {
    fn drop(&mut self) {
        if let Some(reader) = self.reader.take() {
            let _ = self.handle.block_on(reader.close());
        }
    }
}
