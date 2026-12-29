//! `serde` for what is fixed in the program that sends it: words and lists
//! that live as long as the program. The receiving side keeps one copy of each
//! for as long as it runs, and only so many, because there are few.

use std::sync::{Mutex, PoisonError};

use serde::de::{DeserializeOwned, Error};
use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::{NotCovered, OwnCommand};

/// Words that are fixed in the program.
pub(crate) type Words = &'static str;

/// The most different values of one kind that a program receives. Made has far
/// fewer of its own.
const MAX_KNOWN: usize = 512;
/// The most entries of a list, and bytes of a word.
const MAX_ENTRIES: usize = 64;
const MAX_BYTES: usize = 256;

type Known<T> = Mutex<Vec<&'static T>>;

static WORDS: Known<str> = Mutex::new(Vec::new());
static LISTS: Known<[Words]> = Mutex::new(Vec::new());
static COMMANDS: Known<[OwnCommand]> = Mutex::new(Vec::new());
static NOT_COVERED: Known<[NotCovered]> = Mutex::new(Vec::new());

/// The one copy of `value`. `None` when there are too many already.
fn keep<T: ?Sized + PartialEq>(known: &Known<T>, value: Box<T>) -> Option<&'static T> {
    let mut known = known.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some(same) = known.iter().find(|same| ***same == *value) {
        return Some(same);
    }
    if known.len() == MAX_KNOWN {
        return None;
    }
    let value: &'static T = Box::leak(value);
    known.push(value);
    Some(value)
}

fn too_many<E: Error>() -> E {
    E::custom("too many different values")
}

fn word<E: Error>(word: String) -> Result<Words, E> {
    let fits = word.len() <= MAX_BYTES;
    let kept = fits.then(|| keep(&WORDS, word.into_boxed_str())).flatten();
    kept.ok_or_else(too_many)
}

/// For a field of [`Words`].
pub(crate) mod words {
    use super::*;

    pub(crate) fn serialize<S: Serializer>(words: &Words, to: S) -> Result<S::Ok, S::Error> {
        to.serialize_str(words)
    }

    pub(crate) fn deserialize<'de, D: Deserializer<'de>>(from: D) -> Result<Words, D::Error> {
        word(String::deserialize(from)?)
    }
}

/// For a field with a fixed list.
pub(crate) mod list {
    use super::*;

    pub(crate) fn serialize<T: Serialize, S: Serializer>(
        list: &&'static [T],
        to: S,
    ) -> Result<S::Ok, S::Error> {
        list.serialize(to)
    }

    pub(crate) fn deserialize<'de, T: Entry, D: Deserializer<'de>>(
        from: D,
    ) -> Result<&'static [T], D::Error> {
        let sent = Vec::<T::Sent>::deserialize(from)?;
        if sent.len() > MAX_ENTRIES {
            return Err(too_many());
        }
        let list = sent.into_iter().map(T::arrive);
        let list = list.collect::<Result<Box<[T]>, D::Error>>()?;
        keep(T::known(), list).ok_or_else(too_many)
    }
}

/// What a fixed list holds.
pub(crate) trait Entry: PartialEq + Sized + 'static {
    type Sent: DeserializeOwned;
    fn arrive<E: Error>(sent: Self::Sent) -> Result<Self, E>;
    fn known() -> &'static Known<[Self]>;
}

impl Entry for Words {
    type Sent = String;
    fn arrive<E: Error>(sent: String) -> Result<Self, E> {
        word(sent)
    }
    fn known() -> &'static Known<[Self]> {
        &LISTS
    }
}

impl Entry for OwnCommand {
    type Sent = Self;
    fn arrive<E: Error>(sent: Self) -> Result<Self, E> {
        Ok(sent)
    }
    fn known() -> &'static Known<[Self]> {
        &COMMANDS
    }
}

impl Entry for NotCovered {
    type Sent = Self;
    fn arrive<E: Error>(sent: Self) -> Result<Self, E> {
        Ok(sent)
    }
    fn known() -> &'static Known<[Self]> {
        &NOT_COVERED
    }
}

/// The encoded file of an image. A sender that has a better way for the bytes
/// takes them out before, see [`crate::Event::images_mut`].
pub(crate) mod bytes {
    use super::*;
    use base64::{engine::general_purpose::STANDARD, Engine as _};
    use std::sync::Arc;

    pub(crate) fn serialize<S: Serializer>(bytes: &Arc<[u8]>, to: S) -> Result<S::Ok, S::Error> {
        to.serialize_str(&STANDARD.encode(bytes))
    }

    pub(crate) fn deserialize<'de, D: Deserializer<'de>>(from: D) -> Result<Arc<[u8]>, D::Error> {
        let text = String::deserialize(from)?;
        let bytes = STANDARD.decode(text).map_err(D::Error::custom)?;
        Ok(bytes.into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_is_kept_for_good_is_one_copy_of_each_and_limited() {
        static KNOWN: Known<str> = Mutex::new(Vec::new());
        let first = keep(&KNOWN, "first".into()).unwrap();
        let kept = (0..2 * MAX_KNOWN).filter_map(|number| keep(&KNOWN, number.to_string().into()));
        assert_eq!(kept.count(), MAX_KNOWN - 1);
        assert!(std::ptr::eq(keep(&KNOWN, "first".into()).unwrap(), first));
    }
}
