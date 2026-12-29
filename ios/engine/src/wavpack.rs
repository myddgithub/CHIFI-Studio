//! Present a plain WavPack stream to the decoder.
//!
//! An `.iso.wv` image is an ISO 9660 disc that stores one WavPack file.
//! karbon looks for `wvpk` at the start of the source, so that file's extent
//! is exposed as its own reader. Only the disc directory is read, which keeps
//! opening other formats over SMB cheap.

use karbon_audio::decoder::ReadSeek;
use std::io::{self, Read, Seek, SeekFrom};

const SECTOR: u64 = 2048;
const MAX_DIR: u64 = 1024 * 1024;

pub fn unwrap_embedded(mut source: Box<dyn ReadSeek>) -> io::Result<Box<dyn ReadSeek>> {
    let len = source.seek(SeekFrom::End(0))?;
    match embedded_range(&mut *source, len)? {
        Some((start, range_len)) => Ok(Box::new(RangeReader {
            inner: source,
            start,
            len: range_len,
            pos: 0,
        })),
        None => {
            source.seek(SeekFrom::Start(0))?;
            Ok(source)
        }
    }
}

fn read_at(source: &mut dyn ReadSeek, at: u64, buf: &mut [u8]) -> io::Result<()> {
    source.seek(SeekFrom::Start(at))?;
    source.read_exact(buf)
}

fn le32(bytes: &[u8], at: usize) -> u64 {
    u32::from_le_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]]) as u64
}

fn embedded_range(source: &mut dyn ReadSeek, file_len: u64) -> io::Result<Option<(u64, u64)>> {
    if file_len < 17 * SECTOR {
        return Ok(None);
    }
    let mut magic = [0u8; 4];
    read_at(source, 0, &mut magic)?;
    if &magic == b"wvpk" {
        return Ok(None);
    }
    let mut pvd = [0u8; 190];
    read_at(source, 16 * SECTOR, &mut pvd)?;
    if pvd[0] != 1 || &pvd[1..6] != b"CD001" {
        return Ok(None);
    }
    let mut dirs = vec![(le32(&pvd, 158) * SECTOR, le32(&pvd, 166), 0u8)];
    let mut best: Option<(u64, u64)> = None;
    while let Some((dir_at, dir_len, depth)) = dirs.pop() {
        if dir_len == 0 || dir_len > MAX_DIR || dir_at + dir_len > file_len {
            continue;
        }
        let mut dir = vec![0u8; dir_len as usize];
        read_at(source, dir_at, &mut dir)?;
        let mut i = 0usize;
        while i < dir.len() {
            let rec_len = dir[i] as usize;
            if rec_len == 0 {
                i = (i / SECTOR as usize + 1) * SECTOR as usize;
                continue;
            }
            if rec_len < 34 || i + rec_len > dir.len() {
                break;
            }
            let rec = &dir[i..i + rec_len];
            i += rec_len;
            let at = le32(rec, 2) * SECTOR;
            let size = le32(rec, 10);
            let name_len = rec[32] as usize;
            if 33 + name_len > rec.len() {
                continue;
            }
            let name = &rec[33..33 + name_len];
            if rec[25] & 0x02 != 0 {
                if depth < 3 && name != [0] && name != [1] {
                    dirs.push((at, size, depth + 1));
                }
                continue;
            }
            let upper = name.to_ascii_uppercase();
            let stem = upper.split(|b| *b == b';').next().unwrap_or(&[]);
            if !stem.ends_with(b".WV") || size < 32 || at + size > file_len {
                continue;
            }
            read_at(source, at, &mut magic)?;
            if &magic == b"wvpk" && best.is_none_or(|(_, len)| size > len) {
                best = Some((at, size));
            }
        }
    }
    Ok(best)
}

struct RangeReader {
    inner: Box<dyn ReadSeek>,
    start: u64,
    len: u64,
    pos: u64,
}

impl Read for RangeReader {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() || self.pos >= self.len {
            return Ok(0);
        }
        let want = ((self.len - self.pos) as usize).min(buf.len());
        self.inner.seek(SeekFrom::Start(self.start + self.pos))?;
        let n = self.inner.read(&mut buf[..want])?;
        self.pos += n as u64;
        Ok(n)
    }
}

impl Seek for RangeReader {
    fn seek(&mut self, pos: SeekFrom) -> io::Result<u64> {
        let next = match pos {
            SeekFrom::Start(n) => n as i64,
            SeekFrom::End(n) => self.len as i64 + n,
            SeekFrom::Current(n) => self.pos as i64 + n,
        };
        if next < 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "seek before the WavPack stream",
            ));
        }
        self.pos = (next as u64).min(self.len);
        Ok(self.pos)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    fn record(sector: u32, size: u32, flags: u8, name: &[u8]) -> Vec<u8> {
        let mut rec = vec![0u8; 33 + name.len()];
        rec[0] = rec.len() as u8;
        rec[2..6].copy_from_slice(&sector.to_le_bytes());
        rec[10..14].copy_from_slice(&size.to_le_bytes());
        rec[25] = flags;
        rec[32] = name.len() as u8;
        rec[33..].copy_from_slice(name);
        rec
    }

    fn disc(name: &[u8]) -> Vec<u8> {
        let s = SECTOR as usize;
        let mut image = vec![0u8; 20 * s];
        image[16 * s] = 1;
        image[16 * s + 1..16 * s + 6].copy_from_slice(b"CD001");
        let root = record(17, 100, 2, &[0]);
        image[16 * s + 156..16 * s + 156 + root.len()].copy_from_slice(&root);
        let file = record(18, 64, 0, name);
        image[17 * s..17 * s + file.len()].copy_from_slice(&file);
        image[18 * s..18 * s + 4].copy_from_slice(b"wvpk");
        image
    }

    #[test]
    fn embedded_stream_is_exposed_from_the_start() {
        let mut reader = unwrap_embedded(Box::new(Cursor::new(disc(b"ALBUM.WV;1")))).unwrap();
        let mut magic = [0u8; 4];
        reader.read_exact(&mut magic).unwrap();
        assert_eq!(&magic, b"wvpk");
        assert_eq!(reader.seek(SeekFrom::End(0)).unwrap(), 64);
    }

    #[test]
    fn other_files_are_left_alone() {
        let image = disc(b"COVER.JPG;1");
        let len = image.len() as u64;
        let mut reader = unwrap_embedded(Box::new(Cursor::new(image))).unwrap();
        assert_eq!(reader.stream_position().unwrap(), 0);
        assert_eq!(reader.seek(SeekFrom::End(0)).unwrap(), len);

        let mut flac = vec![0u8; 20 * SECTOR as usize];
        flac[..4].copy_from_slice(b"fLaC");
        let mut reader = unwrap_embedded(Box::new(Cursor::new(flac))).unwrap();
        let mut magic = [0u8; 4];
        reader.read_exact(&mut magic).unwrap();
        assert_eq!(&magic, b"fLaC");
    }

    #[test]
    #[ignore = "needs the Nat King Cole .iso.wv on Z:"]
    fn real_iso_wv_unwraps_to_the_embedded_stream() {
        let path = r"Z:\无损音乐\欧美\Nat King Cole\Nat King Cole - 1962 - The Christmas Song (Audio Fidelity AFZ 225) [2.0] (SACD[PS3] - 24bit-88.2kHz).Iso.wv\Nat King Cole - 1962 - The Christmas Song (Audio Fidelity AFZ 225) [2.0] (SACD[PS3] - 24bit-88.2kHz).Iso.wv";
        let file = std::fs::File::open(path).unwrap();
        let mut reader = unwrap_embedded(Box::new(file)).unwrap();
        let mut magic = [0u8; 4];
        reader.read_exact(&mut magic).unwrap();
        assert_eq!(&magic, b"wvpk");
        assert_eq!(reader.seek(SeekFrom::End(0)).unwrap(), 624261692 - 239616);
    }
}
