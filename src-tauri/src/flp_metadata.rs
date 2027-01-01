//! Reads an FL Studio project without FL Studio. Never changes a project of the user.
//! FLP format: FLhd header followed by FLdt events; event 156 = BPM * 1000.
use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::ops::Range;
use std::path::Path;

#[derive(Clone, Debug, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FlpTempo {
    pub bpm: f64,
    pub source: &'static str,
    /// More than one tempo-setting event can be ambiguous. This is NOT a reliable
    /// detector of tempo automation, which is currently unsupported.
    pub tempo_event_count: usize,
    pub needs_tempo_review: bool,
}

fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message.to_owned())
}

fn read_u16<R: Read>(reader: &mut R) -> io::Result<u16> {
    let mut b = [0_u8; 2];
    reader.read_exact(&mut b)?;
    Ok(u16::from_le_bytes(b))
}

fn read_u32<R: Read>(reader: &mut R) -> io::Result<u32> {
    let mut b = [0_u8; 4];
    reader.read_exact(&mut b)?;
    Ok(u32::from_le_bytes(b))
}

fn leb128<R: Read>(reader: &mut R, end: u64, pos: &mut u64) -> io::Result<u64> {
    let mut value = 0u64;
    for shift in (0..35).step_by(7) {
        if *pos >= end {
            return Err(invalid("Truncated FLP variable event length"));
        }
        let mut b = [0u8; 1];
        reader.read_exact(&mut b)?;
        *pos += 1;
        value |= u64::from(b[0] & 0x7f) << shift;
        if b[0] & 0x80 == 0 {
            if value > u64::from(u32::MAX) {
                return Err(invalid("FLP variable event length exceeds 32 bits"));
            }
            return Ok(value);
        }
    }
    Err(invalid(
        "FLP variable event length uses more than five bytes",
    ))
}

/// Reads every event of an FLP and stops at the first broken one. The visitor
/// gets the event ID and where its value starts and ends.
fn each_event<R: Read + Seek>(
    reader: &mut R,
    mut visit: impl FnMut(&mut R, u8, Range<u64>) -> io::Result<()>,
) -> io::Result<()> {
    let file_size = reader.seek(SeekFrom::End(0))?;
    reader.seek(SeekFrom::Start(0))?;
    if file_size < 22 {
        return Err(invalid("FLP too small"));
    }
    let mut magic = [0u8; 4];
    reader.read_exact(&mut magic)?;
    if &magic != b"FLhd" {
        return Err(invalid("Missing FLhd header"));
    }
    let header_len = u64::from(read_u32(reader)?);
    if !(6..=1024).contains(&header_len) || 8u64 + header_len + 8 > file_size {
        return Err(invalid("Invalid FLhd length"));
    }
    reader.seek(SeekFrom::Start(8 + header_len))?;
    reader.read_exact(&mut magic)?;
    if &magic != b"FLdt" {
        return Err(invalid("Missing FLdt event block"));
    }
    let data_len = u64::from(read_u32(reader)?);
    let mut pos = 8u64 + header_len + 8;
    let end = pos
        .checked_add(data_len)
        .ok_or_else(|| invalid("FLdt size overflow"))?;
    if data_len == 0 || end > file_size {
        return Err(invalid("Invalid or truncated FLdt event block"));
    }
    while pos < end {
        let mut id = [0u8; 1];
        reader.read_exact(&mut id)?;
        pos += 1;
        let len = match id[0] {
            0..=63 => 1u64,
            64..=127 => 2u64,
            128..=191 => 4u64,
            _ => leb128(reader, end, &mut pos)?,
        };
        let next = pos
            .checked_add(len)
            .ok_or_else(|| invalid("Event length overflow"))?;
        if next > end {
            return Err(invalid("FLP event extends beyond FLdt"));
        }
        visit(reader, id[0], pos..next)?;
        // Absolute seek after each event prevents accidental desynchronization.
        reader.seek(SeekFrom::Start(next))?;
        pos = next;
    }
    Ok(())
}

/// Parse only the base tempo events in an FLP; the caller must treat tempo
/// automation or multiple tempo events as potentially requiring manual review.
/// Works on any seekable stream so tests can use in-memory FLP fixtures.
pub fn parse_flp_tempo<R: Read + Seek>(reader: &mut R) -> io::Result<FlpTempo> {
    let mut first_modern: Option<f64> = None;
    let mut first_coarse: Option<u16> = None;
    let mut first_fine: Option<u16> = None;
    let mut tempo_events = 0usize;
    each_event(reader, |reader, id, _| {
        match id {
            156 => {
                if first_modern.is_none() {
                    first_modern = Some(f64::from(read_u32(reader)?) / 1000.0);
                }
                tempo_events += 1;
            }
            66 => {
                if first_coarse.is_none() {
                    first_coarse = Some(read_u16(reader)?);
                }
                tempo_events += 1;
            }
            93 if first_fine.is_none() => {
                first_fine = Some(read_u16(reader)?);
            }
            _ => {}
        }
        Ok(())
    })?;

    let (bpm, source) = if let Some(modern) = first_modern {
        (modern, "modern-156")
    } else if let Some(coarse) = first_coarse {
        (
            f64::from(coarse) + f64::from(first_fine.unwrap_or(0)) / 1000.0,
            "legacy-66-93",
        )
    } else {
        return Err(invalid("No known FLP tempo event"));
    };
    if !bpm.is_finite() || !(10.0..=999.0).contains(&bpm) {
        return Err(invalid("FLP tempo outside supported range"));
    }
    Ok(FlpTempo {
        bpm,
        source,
        tempo_event_count: tempo_events,
        needs_tempo_review: tempo_events > 1,
    })
}

pub fn read_flp_tempo(path: &Path) -> io::Result<FlpTempo> {
    let mut f = File::open(path)?;
    parse_flp_tempo(&mut f)
}

/// Event 10: "Show info on opening" of the project.
const SHOW_INFO: u8 = 10;

/// Turns off "Show info on opening" in the private copy that FL Studio
/// renders. FL Studio shows that window on top of everything while the project
/// loads and cannot hide it before the end of the load. Only that one byte
/// changes. Returns false, with the file untouched, when it is already off.
pub fn turn_off_show_info(copy: &Path) -> io::Result<bool> {
    let mut on = Vec::new();
    each_event(
        &mut io::Cursor::new(std::fs::read(copy)?),
        |reader, id, value_at| {
            if id == SHOW_INFO {
                let mut value = [0u8; 1];
                reader.read_exact(&mut value)?;
                if value[0] != 0 {
                    on.push(value_at.start);
                }
            }
            Ok(())
        },
    )?;
    if on.is_empty() {
        return Ok(false);
    }
    let mut file = std::fs::OpenOptions::new().write(true).open(copy)?;
    for position in on {
        file.seek(SeekFrom::Start(position))?;
        file.write_all(&[0])?;
    }
    file.sync_all()?;
    Ok(true)
}

/// Event 202: the data folder of the project, where FL Studio keeps its recordings.
const DATA_FOLDER: u8 = 202;

/// Points the private copy that FL Studio renders to `folder` when the data folder in the project
/// does not exist anymore, as after a move of the project. FL Studio asks what to do before it
/// renders such a project, and nobody can answer in a hidden render. `folder` is the folder of the
/// copy, which has the recordings that moved with the project. Returns false, with the file
/// untouched, when the project has no data folder or the folder is still there.
pub fn repair_data_folder(copy: &Path, folder: &str) -> io::Result<bool> {
    let mut bytes = std::fs::read(copy)?;
    let mut found = None;
    each_event(&mut io::Cursor::new(&bytes), |_, id, value| {
        if id == DATA_FOLDER {
            found = Some(value.start as usize..value.end as usize);
        }
        Ok(())
    })?;
    let Some(value) = found else {
        return Ok(false);
    };
    let units = |bytes: &[u8]| -> Vec<u16> {
        let pairs = bytes.chunks_exact(2);
        pairs.map(|b| u16::from_le_bytes([b[0], b[1]])).collect()
    };
    let stored = String::from_utf16(&units(&bytes[value.clone()]))
        .map_err(|_| invalid("Unknown text in the FLP data folder"))?;
    let stored = Path::new(stored.trim_end_matches('\0'));
    if !stored.is_absolute() || stored.is_dir() {
        return Ok(false);
    }
    let event = value.start - 1 - length_bytes(value.len()).len();
    if bytes[event] != DATA_FOLDER {
        return Err(invalid("Unknown length of the FLP data folder"));
    }
    let text = format!("{}\\\0", folder.trim_end_matches('\\'));
    let text: Vec<u8> = text.encode_utf16().flat_map(u16::to_le_bytes).collect();
    let mut changed = vec![DATA_FOLDER];
    changed.extend(length_bytes(text.len()));
    changed.extend(text);

    let size_at = 8 + u32::from_le_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]) as usize + 4;
    let size = &mut bytes[size_at..size_at + 4];
    let events = u32::from_le_bytes([size[0], size[1], size[2], size[3]]) as usize;
    let events = u32::try_from(events - (value.end - event) + changed.len())
        .map_err(|_| invalid("FLdt size overflow"))?;
    size.copy_from_slice(&events.to_le_bytes());
    bytes.splice(event..value.end, changed);
    let mut file = File::create(copy)?;
    file.write_all(&bytes)?;
    file.sync_all()?;
    Ok(true)
}

/// The names that a project gives to its plugins, and the paths of its samples.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Names {
    pub plugins: Vec<String>,
    pub samples: Vec<String>,
}

/// Event 196: the path of a sample.
const SAMPLE: u8 = 196;
/// Event 201: the plugin of a channel or an effect slot, as FL Studio calls it.
const PLUGIN: u8 = 201;
/// Event 203: the name that the user sees on a channel or an effect slot.
const SHOWN_NAME: u8 = 203;
/// Event 213: the state of a plugin. For a VST it starts with records of an ID, a length and a
/// value, and record 54 is the name of the VST.
const PLUGIN_STATE: u8 = 213;
const VST_NAME: u32 = 54;
/// No name of a plugin or path of a sample is longer than this, in bytes.
const LONGEST_NAME: u64 = 4096;

/// Reads the names of the plugins and the samples of a project.
pub fn names(path: &Path) -> io::Result<Names> {
    let mut names = Names::default();
    let add = |list: &mut Vec<String>, name: &str| {
        let name = name.trim_end_matches('\0').trim();
        if !name.is_empty() && !list.iter().any(|known| known == name) {
            list.push(name.to_owned());
        }
    };
    let text = |reader: &mut io::Cursor<Vec<u8>>, value: &Range<u64>| -> io::Result<String> {
        let mut bytes = vec![0; (value.end - value.start).min(LONGEST_NAME) as usize];
        reader.read_exact(&mut bytes)?;
        let pairs = bytes.chunks_exact(2);
        let units: Vec<u16> = pairs.map(|b| u16::from_le_bytes([b[0], b[1]])).collect();
        Ok(String::from_utf16_lossy(&units))
    };
    each_event(&mut io::Cursor::new(std::fs::read(path)?), |reader, id, value| {
        match id {
            SAMPLE => add(&mut names.samples, &text(reader, &value)?),
            PLUGIN | SHOWN_NAME => add(&mut names.plugins, &text(reader, &value)?),
            PLUGIN_STATE => {
                // The version, then the records.
                let mut at = value.start + 4;
                while at + 12 <= value.end {
                    reader.seek(SeekFrom::Start(at))?;
                    let record = read_u32(reader)?;
                    let low = u64::from(read_u32(reader)?);
                    let length = u64::from(read_u32(reader)?) << 32 | low;
                    at += 12;
                    if length > value.end - at {
                        // Not a VST: FL Studio's own plugins keep their state in other ways.
                        break;
                    }
                    if record == VST_NAME && length <= LONGEST_NAME {
                        let mut name = vec![0; length as usize];
                        reader.read_exact(&mut name)?;
                        add(&mut names.plugins, &String::from_utf8_lossy(&name));
                        break;
                    }
                    at += length;
                }
            }
            _ => {}
        }
        Ok(())
    })?;
    Ok(names)
}

/// The length of a text event, seven bits in each byte, lowest first.
fn length_bytes(mut length: usize) -> Vec<u8> {
    let mut bytes = Vec::new();
    while length > 0x7f {
        bytes.push((length & 0x7f) as u8 | 0x80);
        length >>= 7;
    }
    bytes.push(length as u8);
    bytes
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    fn flp(events: &[u8]) -> Vec<u8> {
        let mut bytes = b"FLhd".to_vec();
        bytes.extend_from_slice(&6u32.to_le_bytes());
        bytes.extend_from_slice(&[0, 0, 1, 0, 96, 0]);
        bytes.extend_from_slice(b"FLdt");
        bytes.extend_from_slice(&(events.len() as u32).to_le_bytes());
        bytes.extend_from_slice(events);
        bytes
    }
    fn modern(bpm_thousandths: u32) -> Vec<u8> {
        let mut ev = vec![156];
        ev.extend_from_slice(&bpm_thousandths.to_le_bytes());
        ev
    }
    #[test]
    fn show_info_is_turned_off_with_only_that_byte_changed() {
        let path = std::env::temp_dir().join(format!("1ce-show-info-{}.flp", std::process::id()));
        // A text event with the bytes of "show info on" inside must stay.
        let mut ev = vec![9, 1, 10, 1, 194, 3, 10, 1, 0];
        ev.extend(modern(140_000));
        let before = flp(&ev);
        std::fs::write(&path, &before).unwrap();
        assert!(turn_off_show_info(&path).unwrap());
        let mut expected = before.clone();
        expected[22 + 3] = 0;
        assert_eq!(std::fs::read(&path).unwrap(), expected);
        assert!(!turn_off_show_info(&path).unwrap());
        let broken = &before[..before.len() - 1];
        std::fs::write(&path, broken).unwrap();
        assert!(turn_off_show_info(&path).is_err());
        assert_eq!(std::fs::read(&path).unwrap(), broken);
        std::fs::remove_file(path).unwrap();
    }
    #[test]
    fn a_project_that_moved_gets_the_folder_of_its_copy() {
        let home = tempfile::tempdir().unwrap();
        let path = home.path().join("beat.flp");
        let folder = home.path().to_str().unwrap();
        let text = |text: &str| -> Vec<u8> {
            let text = format!("{text}\0");
            let bytes: Vec<u8> = text.encode_utf16().flat_map(u16::to_le_bytes).collect();
            let mut event = vec![DATA_FOLDER];
            event.extend(length_bytes(bytes.len()));
            event.extend(bytes);
            event
        };
        let project = |data_folder: &[u8]| {
            let mut events = vec![9, 1, 199, 3, 50, 52, 0];
            events.extend(data_folder);
            events.extend(modern(140_000));
            let mut bytes = flp(&events);
            bytes.extend(b"after the events");
            bytes
        };
        let gone = home.path().join("gone");
        let long = gone.join("a long name ".repeat(12));
        for gone in [&gone, &long] {
            let gone = text(&format!("{}\\", gone.display()));
            std::fs::write(&path, project(&gone)).unwrap();
            assert!(repair_data_folder(&path, folder).unwrap());
            let expected = project(&text(&format!("{folder}\\")));
            assert!(std::fs::read(&path).unwrap() == expected);
            assert!(!repair_data_folder(&path, folder).unwrap());
            assert_eq!(read_flp_tempo(&path).unwrap().bpm, 140.0);
        }
        // No data folder, an empty one, and one that FL Studio finds itself.
        for kept in [vec![], text(""), text("%FLStudioUserData%\\Projects\\")] {
            std::fs::write(&path, project(&kept)).unwrap();
            assert!(!repair_data_folder(&path, folder).unwrap());
            assert!(std::fs::read(&path).unwrap() == project(&kept));
        }
    }
    #[test]
    fn reads_the_names_of_plugins_and_samples() {
        let event = |id: u8, value: &[u8]| {
            let mut event = vec![id];
            event.extend(length_bytes(value.len()));
            event.extend(value);
            event
        };
        let text = |id: u8, text: &str| {
            let text = format!("{text}\0");
            let bytes: Vec<u8> = text.encode_utf16().flat_map(u16::to_le_bytes).collect();
            event(id, &bytes)
        };
        let record = |id: u32, value: &[u8]| {
            let mut record = id.to_le_bytes().to_vec();
            record.extend((value.len() as u64).to_le_bytes());
            record.extend(value);
            record
        };
        let mut vst = 10u32.to_le_bytes().to_vec();
        vst.extend(record(51, &[7; 300]));
        vst.extend(record(54, b"Clarity"));
        vst.extend(record(53, &[1; 20]));
        let mut events = modern(140_000);
        events.extend(text(PLUGIN, "Fruity Wrapper"));
        events.extend(text(SHOWN_NAME, "Lead"));
        events.extend(event(PLUGIN_STATE, &vst));
        events.extend(event(PLUGIN_STATE, &[255; 40]));
        events.extend(event(PLUGIN_STATE, &[1, 2]));
        events.extend(text(SAMPLE, "Z:\\packs\\kick.wav"));
        events.extend(text(SAMPLE, "Z:\\packs\\kick.wav"));
        events.extend(text(SAMPLE, ""));
        let project = tempfile::NamedTempFile::new().unwrap();
        std::fs::write(project.path(), flp(&events)).unwrap();
        let names = names(project.path()).unwrap();
        assert_eq!(names.plugins, ["Fruity Wrapper", "Lead", "Clarity"]);
        assert_eq!(names.samples, ["Z:\\packs\\kick.wav"]);
    }
    #[test]
    fn reads_three_140_bpm_event_156_fixtures() {
        for _ in 0..3 {
            let parsed = parse_flp_tempo(&mut Cursor::new(flp(&modern(140_000)))).unwrap();
            assert_eq!(parsed.bpm, 140.0);
            assert_eq!(parsed.source, "modern-156");
            assert!(!parsed.needs_tempo_review);
        }
    }
    #[test]
    fn reads_fractional_modern_bpm_and_skips_variable_events() {
        let mut ev = vec![192, 0x82, 0x01]; // variable event with 130-byte payload
        ev.extend_from_slice(&[0u8; 130]);
        ev.extend(modern(137_500));
        let parsed = parse_flp_tempo(&mut Cursor::new(flp(&ev))).unwrap();
        assert_eq!(parsed.bpm, 137.5);
    }
    #[test]
    fn reads_legacy_whole_and_fractional_bpm() {
        let mut ev = vec![66];
        ev.extend_from_slice(&135u16.to_le_bytes());
        ev.push(93);
        ev.extend_from_slice(&250u16.to_le_bytes());
        let parsed = parse_flp_tempo(&mut Cursor::new(flp(&ev))).unwrap();
        assert_eq!(parsed.bpm, 135.25);
        assert_eq!(parsed.source, "legacy-66-93");
    }
    #[test]
    fn multiple_tempo_events_trigger_review() {
        let mut events = modern(140_000);
        events.extend(modern(120_000));
        let parsed = parse_flp_tempo(&mut Cursor::new(flp(&events))).unwrap();
        assert_eq!(parsed.bpm, 140.0);
        assert!(parsed.needs_tempo_review);
    }
    #[test]
    fn rejects_malformed_truncated_and_out_of_range() {
        for bytes in [
            b"not a project".to_vec(),
            flp(&[156, 1]),
            flp(&[192, 0x80]),
            flp(&modern(9_000)),
        ] {
            assert!(parse_flp_tempo(&mut Cursor::new(bytes)).is_err());
        }
    }
    #[test]
    fn legacy_missing_fine_uses_integer_only() {
        let mut ev = vec![66];
        ev.extend_from_slice(&100u16.to_le_bytes());
        let parsed = parse_flp_tempo(&mut Cursor::new(flp(&ev))).unwrap();
        assert_eq!(parsed.bpm, 100.0);
    }
}
