//! The worker: gathers the WAV files of a send, opens the chat and waits for "Document".
use super::{
    send::{File, State, OPENING},
    window::{Given, Offer, Page},
    *,
};
use crate::{
    beat_wav::{files, online},
    fl_send::cloud::{self, signed_in, Fail},
};
use reqwest::Client;
use std::{io::Read, time::Duration};

pub(super) const NO_WAV: &str = "This beat has only an MP3 on 1CE. Get its WAV first.";
const OTHER: &str = "Click Document, not another button, so WhatsApp keeps the WAV as it is.";
const REFUSED: &str =
    "WhatsApp did not take the files. Click Show files and drag them into the chat.";
const CLOSED: &str = "The WhatsApp window is closed. Open it to go on.";
const CLOSED_LATE: &str =
    "The WhatsApp window is closed. If you already sent the files, mark them as sent.";
const CODE: &str = "Scan the QR code in the WhatsApp window with your phone.";
const LOADING: &str =
    "WhatsApp is loading. If it takes long, check the internet and open it again.";

/// The WAV of each beat, from 1CE or from this PC. Refuses the whole send when one is missing.
pub(super) fn look(outside: &dyn Outside, beats: &[String]) -> Result<Vec<File>, Refused> {
    let rows = cloud::ask(outside, |cloud| {
        online::each(beats, |id| {
            let Some(beat) = online::found(online::row(cloud, id))? else {
                return Ok(None);
            };
            let wav = match beat.wav {
                Some((file, 0)) => Some((file, block_on(cloud.peek(file))?.1)),
                Some(wav) => Some(wav),
                None => {
                    let (is_wav, size) = block_on(cloud.peek(beat.audio))?;
                    is_wav.then_some((beat.audio, size))
                }
            };
            Ok(Some((beat, wav)))
        })
    })?;
    let without = |code, error: &str, beats: Vec<String>| Refused {
        code,
        error: error.into(),
        beats,
    };
    let lost = beats.iter().zip(&rows).filter(|(_, row)| row.is_none());
    let lost: Vec<_> = lost.map(|(id, _)| id.clone()).collect();
    if !lost.is_empty() {
        return Err(without("beat_gone", online::GONE, lost));
    }
    let wavs = outside.wavs()?;
    let (mut files, mut missing) = (Vec::<File>::new(), Vec::new());
    for (beat, wav) in rows.into_iter().flatten() {
        let (online, size) = match (wav, wavs.find(&beat.id)) {
            (Some((file, size)), _) => (Some(file), size),
            (None, Some(saved)) => (None, saved.size),
            (None, None) => {
                missing.push(beat.id);
                continue;
            }
        };
        files.push(File {
            name: free_name(&files, &beat.title),
            beat_id: beat.id,
            title: beat.title,
            size,
            ready: false,
            online,
        });
    }
    match missing.len() {
        0 => Ok(files),
        1 => Err(without("wav_missing", NO_WAV, missing)),
        many => {
            let only = format!("{many} beats have only an MP3 on 1CE. Get their WAV first.");
            Err(without("wav_missing", &only, missing))
        }
    }
}
/// Two beats can have the same title, two files in one folder cannot.
fn free_name(taken: &[File], title: &str) -> String {
    let mut name = files::name(title, ".wav");
    let mut number = 1;
    while taken
        .iter()
        .any(|file| file.name.to_lowercase() == name.to_lowercase())
    {
        number += 1;
        name = files::name(title, &format!(" ({number}).wav"));
    }
    name
}
/// Only a WAV goes to WhatsApp, whatever a file is called.
fn is_wav(path: &Path) -> bool {
    let mut start = [0; 12];
    let read = std::fs::File::open(path).and_then(|mut file| file.read_exact(&mut start));
    read.is_ok() && matches!(&start[..4], b"RIFF" | b"RF64") && &start[8..] == b"WAVE"
}

pub(super) fn run(sends: &Sends, outside: &dyn Outside) {
    let client = cloud::client();
    loop {
        let id = sends.wait_for(|send| !send.ended());
        step(sends, outside, &client, &id);
        std::thread::sleep(Duration::from_millis(500));
    }
}

/// One look at the open send. The state says where it is, the window says what happened.
pub(super) fn step(sends: &Sends, outside: &dyn Outside, client: &Client, id: &str) {
    let Ok(send) = sends.get(id) else { return };
    let done = match send.state {
        State::Preparing => prepare(sends, outside, client, &send),
        State::Connecting | State::Ready | State::Attached => follow(sends, outside, &send),
        _ => Ok(()),
    };
    if let Err(fail) = done {
        outside.offer(None);
        sends.settle(id, |send| {
            // cancelled or marked meanwhile: the send already says so
            if !send.ended() {
                send.stopped(fail);
            }
        });
    }
}

/// Changes the open send. Refused when it ended meanwhile.
fn note(sends: &Sends, id: &str, edit: impl FnOnce(&mut Send)) -> Result<Send, Fail> {
    sends.change(id, |send| {
        if send.ended() {
            return Err(Fail::Cancelled);
        }
        edit(send);
        Ok(())
    })
}

fn prepare(sends: &Sends, outside: &dyn Outside, client: &Client, send: &Send) -> Result<(), Fail> {
    let folder = outside.folders()?.join(&send.id);
    let disk = |_| {
        let full = "Could not put the WAV files together on this PC. Check the free space.";
        Fail::coded("disk", full)
    };
    std::fs::create_dir_all(&folder).map_err(disk)?;
    let gone = |file: &File| {
        let gone = format!("The WAV of {} is not there anymore. Try again.", file.title);
        Fail::coded("file_gone", gone)
    };
    let got = &send.live.got;
    let ready = |index: usize| {
        note(sends, &send.id, |send| send.files[index].ready = true).map(|_| {
            got.store(0, Ordering::Relaxed);
        })
    };
    let wavs = outside.wavs()?;
    let mut online = Vec::new();
    for (index, file) in send.files.iter().enumerate() {
        let to = folder.join(&file.name);
        if intact(&to, file.size) {
            ready(index)?;
            continue;
        }
        // the WAV on 1CE counts, and the one on this PC only when it is the same upload
        let same = |saved: &files::Saved| {
            saved.size == file.size && (file.online.is_none() || saved.online == file.online)
        };
        match wavs.find(&file.beat_id).filter(same) {
            Some(saved) => {
                files::link(&saved.path, &to).map_err(disk)?;
                if !is_wav(&to) {
                    return Err(Fail::coded("wav_missing", NO_WAV));
                }
                ready(index)?;
            }
            None => match file.online {
                Some(audio) => online.push((index, audio, file, to)),
                None => return Err(gone(file)),
            },
        }
    }
    if !online.is_empty() {
        signed_in(
            client,
            outside,
            || {
                Ok(sends
                    .get(&send.id)?
                    .files
                    .iter()
                    .filter(|file| file.ready)
                    .count())
            },
            || Ok(()),
            |cloud, _| {
                for (index, audio, file, to) in &online {
                    if intact(to, file.size) {
                        continue;
                    }
                    let part = folder.join("new.part");
                    got.store(0, Ordering::Relaxed);
                    let saved = cloud.download(*audio, &part, got, &send.live.stop);
                    match block_on(saved) {
                        // 1CE does not have the file anymore
                        Err(Fail::Resend) => return Err(gone(file)),
                        saved => saved?,
                    };
                    if !is_wav(&part) {
                        return Err(Fail::coded("wav_missing", NO_WAV));
                    }
                    if !intact(&part, file.size) {
                        return Err(gone(file));
                    }
                    std::fs::rename(&part, to).map_err(disk)?;
                    ready(*index)?;
                }
                Ok(())
            },
        )?;
    }
    let send = note(sends, &send.id, |send| {
        send.enter(State::Connecting, OPENING);
    })?;
    outside.show(send.phone())?;
    Ok(())
}
/// A file of an earlier try that is whole.
pub(super) fn intact(path: &Path, size: u64) -> bool {
    std::fs::metadata(path).is_ok_and(|file| file.is_file() && file.len() == size)
}

fn follow(sends: &Sends, outside: &dyn Outside, send: &Send) -> Result<(), Fail> {
    let say = |state: State, message: &str| {
        if send.state == state && send.message == message {
            return Ok(());
        }
        note(sends, &send.id, |send| send.enter(state, message)).map(|_| ())
    };
    let wait = match outside.page() {
        Page::Chats => None,
        Page::Loading => Some(LOADING),
        Page::Code => Some(CODE),
        Page::Closed if send.can_done() => Some(CLOSED_LATE),
        Page::Closed => Some(CLOSED),
    };
    if let Some(message) = wait {
        return say(State::Connecting, message);
    }
    if send.state == State::Connecting {
        let folder = outside.folders()?.join(&send.id);
        let files = send.files.iter();
        let files = files.map(|file| (folder.join(&file.name), file.size));
        outside.offer(Some(Offer(files.collect())));
        // cancelled in this moment: take the files back
        let ready = note(sends, &send.id, Send::ready).inspect_err(|_| outside.offer(None));
        return ready.map(|_| ());
    }
    match outside.given() {
        None => Ok(()),
        Some(Given::Files) => note(sends, &send.id, Send::attached).map(|_| ()),
        Some(Given::Other) => say(send.state, OTHER),
        Some(Given::Refused) => say(State::Ready, REFUSED),
        Some(Given::Gone) => {
            let gone = "A WAV file of this send was moved or changed. Try again.";
            Err(Fail::coded("file_gone", gone))
        }
    }
}
