//! The stems ZIP that 1CE takes: the rendered stems of one export, compressed, in app data. It is
//! the same byte for byte on every build, so a repeated upload is recognized by its checksum.
use flate2::{write::DeflateEncoder, Compression, Crc};
use std::{
    fs::File,
    io::{self, BufWriter, Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
};

/// What 1CE takes for one stems file.
pub(super) const LIMIT: u64 = 250 * 1024 * 1024;

#[derive(Debug, PartialEq)]
pub(super) enum Failed {
    /// Over the limit of 1CE: the stems stay on this PC.
    TooLarge,
    Cancelled,
    Other(String),
}
impl From<io::Error> for Failed {
    fn from(_: io::Error) -> Self {
        Failed::Other("Could not pack the stems on this PC. Check the free space.".into())
    }
}

struct Entry {
    name: Vec<u8>,
    crc: u32,
    packed: u32,
    size: u32,
    offset: u32,
}

/// 2026-01-01 00:00, fixed so the ZIP does not change between builds.
const DATE: u16 = ((2026 - 1980) << 9) | (1 << 5) | 1;
const UTF8: u16 = 1 << 11;

fn fields(entry: &Entry) -> Vec<u8> {
    let mut out = Vec::with_capacity(26);
    for value in [20u16, UTF8, 8, 0, DATE] {
        out.extend(value.to_le_bytes());
    }
    for value in [entry.crc, entry.packed, entry.size] {
        out.extend(value.to_le_bytes());
    }
    out.extend((entry.name.len() as u16).to_le_bytes());
    out.extend(0u16.to_le_bytes());
    out
}

struct Counted<W> {
    inner: W,
    written: u64,
}
impl<W: Write> Write for Counted<W> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        let count = self.inner.write(bytes)?;
        self.written += count as u64;
        Ok(count)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}

/// Writes `files` (name inside the ZIP, path) to `target`. A failed build leaves no file there.
pub(super) fn build(
    files: &[(String, PathBuf)],
    target: &Path,
    limit: u64,
    cancel: &AtomicBool,
) -> Result<u64, Failed> {
    let folder = target.parent().ok_or(Failed::TooLarge)?;
    std::fs::create_dir_all(folder)?;
    let mut temp = tempfile::NamedTempFile::new_in(folder)?;
    let size = write(files, temp.as_file_mut(), limit, cancel)?;
    temp.as_file().sync_all()?;
    temp.persist(target).map_err(|error| error.error)?;
    Ok(size)
}

fn write(
    files: &[(String, PathBuf)],
    out: &mut File,
    limit: u64,
    cancel: &AtomicBool,
) -> Result<u64, Failed> {
    let mut entries = Vec::<Entry>::new();
    let mut offset = 0u64;
    let mut buffer = vec![0u8; 256 * 1024];
    for (name, path) in files {
        let mut entry = Entry {
            name: name.as_bytes().to_vec(),
            crc: 0,
            packed: 0,
            size: 0,
            offset: u32::try_from(offset).map_err(|_| Failed::TooLarge)?,
        };
        let header = 30 + entry.name.len() as u64;
        out.seek(SeekFrom::Start(offset + header))?;
        let mut source = File::open(path)?;
        let mut packed = DeflateEncoder::new(
            Counted {
                inner: BufWriter::new(&mut *out),
                written: 0,
            },
            Compression::fast(),
        );
        let mut crc = Crc::new();
        loop {
            if cancel.load(Ordering::Acquire) {
                return Err(Failed::Cancelled);
            }
            let count = source.read(&mut buffer)?;
            if count == 0 {
                break;
            }
            crc.update(&buffer[..count]);
            packed.write_all(&buffer[..count])?;
            if offset + header + packed.get_ref().written > limit {
                return Err(Failed::TooLarge);
            }
        }
        let mut done = packed.finish()?;
        done.flush()?;
        entry.crc = crc.sum();
        entry.packed = u32::try_from(done.written).map_err(|_| Failed::TooLarge)?;
        entry.size = crc.amount();
        drop(done);
        out.seek(SeekFrom::Start(offset))?;
        out.write_all(b"PK\x03\x04")?;
        out.write_all(&fields(&entry))?;
        out.write_all(&entry.name)?;
        offset += header + u64::from(entry.packed);
        entries.push(entry);
    }
    let mut end = Vec::new();
    for entry in &entries {
        end.extend(b"PK\x01\x02");
        end.extend(20u16.to_le_bytes());
        end.extend(fields(entry));
        end.extend([0u8; 10]);
        end.extend(entry.offset.to_le_bytes());
        end.extend(&entry.name);
    }
    let directory = end.len() as u32;
    let count = u16::try_from(entries.len()).map_err(|_| Failed::TooLarge)?;
    end.extend(b"PK\x05\x06\0\0\0\0");
    end.extend(count.to_le_bytes());
    end.extend(count.to_le_bytes());
    end.extend(directory.to_le_bytes());
    end.extend((offset as u32).to_le_bytes());
    end.extend(0u16.to_le_bytes());
    let size = offset + end.len() as u64;
    if size > limit {
        return Err(Failed::TooLarge);
    }
    out.seek(SeekFrom::Start(offset))?;
    out.write_all(&end)?;
    Ok(size)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zip_has_the_same_bytes_every_time_and_opens_with_the_original_audio() {
        let temp = tempfile::tempdir().unwrap();
        let audio: Vec<u8> = (0..700_000u32).map(|i| (i / 7) as u8).collect();
        let source = temp.path().join("master_Kick.wav");
        std::fs::write(&source, &audio).unwrap();
        let files = [
            ("Kick é.wav".to_owned(), source.clone()),
            ("Two.wav".into(), source),
        ];
        let go = AtomicBool::new(false);
        let (one, two) = (temp.path().join("work/a.zip"), temp.path().join("b.zip"));
        let size = build(&files, &one, LIMIT, &go).unwrap();
        build(&files, &two, LIMIT, &go).unwrap();
        let zip = std::fs::read(&one).unwrap();
        assert_eq!(zip.len() as u64, size);
        assert_eq!(zip, std::fs::read(&two).unwrap());
        assert!(size < audio.len() as u64);

        // the first entry: header, then the compressed audio
        let number = |at: usize| u32::from_le_bytes(zip[at..at + 4].try_into().unwrap());
        assert_eq!(&zip[..4], b"PK\x03\x04");
        let (packed, original) = (number(18) as usize, number(22) as usize);
        let start = 30 + files[0].0.len();
        let mut opened = Vec::new();
        flate2::read::DeflateDecoder::new(&zip[start..start + packed])
            .read_to_end(&mut opened)
            .unwrap();
        assert_eq!((opened.len(), opened), (original, audio));

        // over the limit or cancelled: no file is left behind
        let none = temp.path().join("c.zip");
        assert_eq!(build(&files, &none, 100, &go), Err(Failed::TooLarge));
        let stop = AtomicBool::new(true);
        assert_eq!(build(&files, &none, LIMIT, &stop), Err(Failed::Cancelled));
        assert!(!none.exists());
        assert_eq!(std::fs::read_dir(temp.path()).unwrap().count(), 3);
    }
}
