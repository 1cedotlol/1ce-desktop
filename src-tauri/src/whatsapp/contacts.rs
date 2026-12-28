//! The people who get WAV files: typed in the app, kept in one file on this PC. The app never
//! reads the address book of WhatsApp.
use crate::{
    connected_apps::uuid_shape,
    job_store::{uuid, write_json, Refused},
};
use serde::{Deserialize, Serialize};
use std::{
    io::ErrorKind,
    path::PathBuf,
    sync::{Mutex, MutexGuard},
};

const MOST: usize = 500;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct Contact {
    /// `None`: a number that was typed for one send.
    pub(super) id: Option<String>,
    pub(super) name: String,
    pub(super) phone: String,
}

/// A number as WhatsApp wants it: `+`, the country and the rest, without spaces.
pub(super) fn phone(typed: &str) -> Result<String, Refused> {
    let extra = |sign: &char| {
        // the last three come along when a number is copied from another app
        sign.is_whitespace()
            || "-().".contains(*sign)
            || ('\u{2010}'..='\u{2015}').contains(sign)
            || ('\u{200b}'..='\u{200f}').contains(sign)
            || ('\u{202a}'..='\u{202e}').contains(sign)
            || ('\u{2066}'..='\u{2069}').contains(sign)
    };
    let phone: String = typed.chars().filter(|sign| !extra(sign)).collect();
    let digits = phone.strip_prefix('+').unwrap_or_default();
    let good = (8..=15).contains(&digits.len())
        && !digits.starts_with('0')
        && digits.bytes().all(|digit| digit.is_ascii_digit());
    good.then_some(phone).ok_or_else(|| {
        let example = "Type the number with + and the country code, such as +55 11 91234-5678.";
        Refused::new("phone_invalid", example)
    })
}
fn name(typed: &str) -> Result<String, Refused> {
    let name = typed.trim();
    let good = (1..=80).contains(&name.chars().count()) && !name.chars().any(char::is_control);
    let bad = || Refused::new("name_invalid", "Type a name with up to 80 letters.");
    good.then(|| name.to_owned()).ok_or_else(bad)
}
fn gone() -> Refused {
    Refused::new("contact_gone", "This contact is not on the list anymore.")
}

pub(super) struct Contacts {
    file: PathBuf,
    one: Mutex<()>,
}
impl Contacts {
    pub(super) fn new(file: PathBuf) -> Self {
        Contacts {
            file,
            one: Mutex::default(),
        }
    }
    fn lock(&self) -> MutexGuard<'_, ()> {
        self.one.lock().unwrap_or_else(|error| error.into_inner())
    }
    fn read(&self) -> Result<Vec<Contact>, Refused> {
        // a list that cannot be read must not be replaced by an empty one
        let broken = || Refused::new("disk", "Could not read the contacts on this PC.");
        match std::fs::read(&self.file) {
            Ok(bytes) => serde_json::from_slice(&bytes).map_err(|_| broken()),
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(Vec::new()),
            Err(_) => Err(broken()),
        }
    }
    fn write(&self, contacts: &mut [Contact]) -> Result<(), Refused> {
        contacts.sort_by_cached_key(|contact| (contact.name.to_lowercase(), contact.phone.clone()));
        let full = "Could not save the contacts on this PC. Check the free space.";
        let folder = self.file.parent().map(std::fs::create_dir_all);
        folder
            .unwrap_or(Ok(()))
            .and_then(|()| write_json(&self.file, &contacts))
            .map_err(|_| Refused::new("disk", full))
    }

    /// By name. `query` looks in the name and in the number.
    pub(super) fn list(&self, query: &str) -> Result<Vec<Contact>, Refused> {
        let _one = self.lock();
        let mut contacts = self.read()?;
        let words = query.trim().to_lowercase();
        let digits: String = query.chars().filter(char::is_ascii_digit).collect();
        contacts.retain(|contact| {
            contact.name.to_lowercase().contains(&words)
                || !digits.is_empty() && contact.phone.contains(&digits)
        });
        Ok(contacts)
    }
    pub(super) fn get(&self, id: &str) -> Result<Contact, Refused> {
        let mut all = self.list("")?.into_iter();
        let found = all.find(|contact| contact.id.as_deref() == Some(id));
        found.ok_or_else(gone)
    }
    /// The saved contact with this number, or the number alone.
    pub(super) fn with(&self, phone: String) -> Result<Contact, Refused> {
        let saved = self.list("")?.into_iter();
        let saved = saved.into_iter().find(|contact| contact.phone == phone);
        Ok(saved.unwrap_or(Contact {
            id: None,
            name: phone.clone(),
            phone,
        }))
    }

    /// Without `id`: a new contact, or a new name for the one that has this number.
    pub(super) fn save(
        &self,
        id: Option<&str>,
        typed_name: &str,
        number: &str,
    ) -> Result<Contact, Refused> {
        let (name, phone) = (name(typed_name)?, phone(number)?);
        let _one = self.lock();
        let mut contacts = self.read()?;
        let holder = contacts.iter().position(|contact| contact.phone == phone);
        let at = match id {
            None => holder,
            Some(id) => {
                let mine = |contact: &Contact| contact.id.as_deref() == Some(id);
                let at = contacts.iter().position(mine).ok_or_else(gone)?;
                if let Some(other) = holder.filter(|other| *other != at) {
                    let taken = format!("{} already has this number.", contacts[other].name);
                    return Err(Refused::new("phone_invalid", taken));
                }
                Some(at)
            }
        };
        let id = match at {
            Some(at) => contacts.remove(at).id.filter(|id| uuid_shape(id)),
            None if contacts.len() >= MOST => {
                let full = "The list is full. Remove a contact first.";
                return Err(Refused::new("too_many", full));
            }
            None => None,
        };
        let contact = Contact {
            id: Some(id.map_or_else(uuid, Ok)?),
            name,
            phone,
        };
        contacts.push(contact.clone());
        self.write(&mut contacts)?;
        Ok(contact)
    }
    pub(super) fn remove(&self, id: &str) -> Result<Vec<Contact>, Refused> {
        let _one = self.lock();
        let mut contacts = self.read()?;
        let before = contacts.len();
        contacts.retain(|contact| contact.id.as_deref() != Some(id));
        if contacts.len() != before {
            self.write(&mut contacts)?;
        }
        Ok(contacts)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_number_needs_the_country() {
        for typed in [
            "+55 11 91234-5678",
            " +55 (11) 91234.5678 ",
            "\u{202a}+55\u{a0}11 91234\u{2011}5678\u{202c}",
        ] {
            assert_eq!(phone(typed).unwrap(), "+5511912345678", "{typed:?}");
        }
        for typed in [
            "",
            "+",
            "11 91234-5678",
            "5511912345678",
            "+0055 11 91234",
            "+55 11 abc",
            "+1234567",
            "+1234567890123456",
            "++5511912345678",
            "+55119123456&text=x",
        ] {
            assert_eq!(phone(typed).unwrap_err().code, "phone_invalid", "{typed:?}");
        }
    }

    #[test]
    fn keeps_one_contact_per_number() {
        let folder = tempfile::tempdir().unwrap();
        let contacts = Contacts::new(folder.path().join("whatsapp/contacts.json"));
        assert_eq!(contacts.list("").unwrap(), []);
        let zed = contacts.save(None, " Zed ", "+55 11 90000-0001").unwrap();
        let ana = contacts.save(None, "ana", "+55 11 90000-0002").unwrap();
        assert_eq!(contacts.list("").unwrap(), [ana.clone(), zed.clone()]);
        assert_eq!(contacts.list("ZE").unwrap(), std::slice::from_ref(&zed));
        assert_eq!(
            contacts.list("0000-0002").unwrap(),
            std::slice::from_ref(&ana)
        );
        assert_eq!(contacts.list("nobody").unwrap(), []);

        // the same number again is the same contact
        let id = zed.id.clone().unwrap();
        let again = contacts.save(None, "Zed B", "+5511900000001").unwrap();
        assert_eq!(again.id.as_ref(), Some(&id));
        assert_eq!(contacts.list("").unwrap().len(), 2);
        // but one contact cannot take the number of another
        let taken = contacts.save(Some(&id), "Zed", &ana.phone).unwrap_err();
        assert_eq!(taken.error, "ana already has this number.");
        let moved = contacts.save(Some(&id), "Zed", "+5511900000003").unwrap();
        assert_eq!(contacts.get(&id).unwrap(), moved);
        assert_eq!(contacts.with(moved.phone.clone()).unwrap(), moved);
        assert_eq!(contacts.with("+4915100000000".into()).unwrap().id, None);

        assert_eq!(contacts.remove(&id).unwrap(), [ana]);
        assert_eq!(contacts.get(&id).unwrap_err().code, "contact_gone");
        let lost = contacts.save(Some(&id), "Zed", "+5511900000003");
        assert_eq!(lost.unwrap_err().code, "contact_gone");
        for name in ["", "  ", "a\nb"] {
            let bad = contacts.save(None, name, "+5511900000009").unwrap_err();
            assert_eq!(bad.code, "name_invalid");
        }
    }

    #[test]
    fn a_broken_list_is_not_replaced() {
        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join("contacts.json");
        std::fs::write(&file, "[{").unwrap();
        let contacts = Contacts::new(file.clone());
        let refused = contacts.save(None, "Ana", "+5511900000001").unwrap_err();
        assert_eq!(refused.code, "disk");
        assert_eq!(std::fs::read(&file).unwrap(), b"[{");
    }
}
