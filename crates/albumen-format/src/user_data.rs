//! The user-data record payload: one change to the user's work.
//!
//! The journal (`spec/SPEC.md` section 13) is a `.mva` file that holds only
//! these records and commit records. A record is:
//!
//! | Size | Field                                             |
//! | ---- | ------------------------------------------------- |
//! | 1    | Kind. `1` tag, `2` favorite, `3` caption, `4` album, `5` album member |
//! | 1    | Action. `1` set, `2` remove                        |
//! | rest | Subject, by kind. Below.                           |
//!
//! Originals are named by their BLAKE3 hash and albums by an ID the writer
//! chooses. Nothing here says whether an original or an album exists: a
//! record may name one that is in no pack.

use crate::constants::MAX_USER_TEXT_LEN;
use crate::error::FormatError;

/// What a user-data record is about.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum Kind {
    /// A tag on one original.
    Tag = 1,
    /// One original marked as a favorite.
    Favorite = 2,
    /// The caption of one original.
    Caption = 3,
    /// An album, created or removed.
    Album = 4,
    /// One original in or out of an album.
    AlbumMember = 5,
}

impl Kind {
    /// The numeric kind byte stored in a record.
    #[must_use]
    pub const fn to_u8(self) -> u8 {
        self as u8
    }

    /// Converts a kind byte into a known kind.
    #[must_use]
    pub const fn from_u8(byte: u8) -> Option<Self> {
        match byte {
            1 => Some(Self::Tag),
            2 => Some(Self::Favorite),
            3 => Some(Self::Caption),
            4 => Some(Self::Album),
            5 => Some(Self::AlbumMember),
            _ => None,
        }
    }
}

impl core::fmt::Display for Kind {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str(match self {
            Self::Tag => "tag",
            Self::Favorite => "favorite",
            Self::Caption => "caption",
            Self::Album => "album",
            Self::AlbumMember => "album member",
        })
    }
}

/// What a record does.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum Action {
    /// Set, add or replace.
    Set = 1,
    /// Remove.
    Remove = 2,
}

impl Action {
    /// The numeric action byte stored in a record.
    #[must_use]
    pub const fn to_u8(self) -> u8 {
        self as u8
    }

    /// Converts an action byte into a known action.
    #[must_use]
    pub const fn from_u8(byte: u8) -> Option<Self> {
        match byte {
            1 => Some(Self::Set),
            2 => Some(Self::Remove),
            _ => None,
        }
    }
}

impl core::fmt::Display for Action {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str(match self {
            Self::Set => "set",
            Self::Remove => "remove",
        })
    }
}

/// The subject of a record, by kind.
///
/// The text is UTF-8 without a NUL byte, and is compared exactly: `Paris`
/// and `paris` are two tags. A writer must not normalise it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Subject {
    /// A favorite: the original's BLAKE3 hash.
    Favorite {
        /// The original's BLAKE3 hash.
        original: [u8; 32],
    },
    /// A tag: the original's BLAKE3 hash and the tag.
    Tag {
        /// The original's BLAKE3 hash.
        original: [u8; 32],
        /// The tag.
        text: String,
    },
    /// A caption: the original's BLAKE3 hash and the caption.
    Caption {
        /// The original's BLAKE3 hash.
        original: [u8; 32],
        /// The caption. Empty removes the caption.
        text: String,
    },
    /// An album: its ID, and its name when it is set.
    Album {
        /// The album's ID. Never 0.
        album: u64,
        /// The album's name. Empty when the album is removed.
        name: String,
    },
    /// An album member: the album's ID and the original's BLAKE3 hash.
    AlbumMember {
        /// The album's ID. Never 0.
        album: u64,
        /// The original's BLAKE3 hash.
        original: [u8; 32],
    },
}

/// One change to the user's work: the payload of a `0x84` frame.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UserRecord {
    /// What the record is about.
    pub kind: Kind,
    /// What it does.
    pub action: Action,
    /// What it applies to.
    pub subject: Subject,
}

impl UserRecord {
    /// A tag set on an original.
    ///
    /// # Errors
    ///
    /// [`FormatError::UserTextTooLong`] or [`FormatError::UserTextHasNul`].
    pub fn tag(original: [u8; 32], text: impl Into<String>) -> Result<Self, FormatError> {
        let text = check_text(text.into())?;
        Ok(Self {
            kind: Kind::Tag,
            action: Action::Set,
            subject: Subject::Tag { original, text },
        })
    }

    /// A tag removed from an original.
    ///
    /// # Errors
    ///
    /// As [`Self::tag`].
    pub fn untag(original: [u8; 32], text: impl Into<String>) -> Result<Self, FormatError> {
        let text = check_text(text.into())?;
        Ok(Self {
            kind: Kind::Tag,
            action: Action::Remove,
            subject: Subject::Tag { original, text },
        })
    }

    /// An original marked, or unmarked, as a favorite.
    #[must_use]
    pub fn favorite(original: [u8; 32], set: bool) -> Self {
        Self {
            kind: Kind::Favorite,
            action: if set { Action::Set } else { Action::Remove },
            subject: Subject::Favorite { original },
        }
    }

    /// An original's caption replaced. An empty caption removes it.
    ///
    /// # Errors
    ///
    /// [`FormatError::UserTextTooLong`] or [`FormatError::UserTextHasNul`].
    pub fn caption(original: [u8; 32], text: impl Into<String>) -> Result<Self, FormatError> {
        let text = check_text(text.into())?;
        Ok(Self {
            kind: Kind::Caption,
            action: Action::Set,
            subject: Subject::Caption { original, text },
        })
    }

    /// An album created. Its ID must not be 0, and the caller must see that
    /// no living album already uses it.
    ///
    /// # Errors
    ///
    /// [`FormatError::AlbumIdZero`], [`FormatError::UserTextTooLong`] or
    /// [`FormatError::UserTextHasNul`].
    pub fn album(album: u64, name: impl Into<String>) -> Result<Self, FormatError> {
        check_album_id(album)?;
        let name = check_text(name.into())?;
        Ok(Self {
            kind: Kind::Album,
            action: Action::Set,
            subject: Subject::Album { album, name },
        })
    }

    /// An album removed. Its members are removed with it.
    ///
    /// # Errors
    ///
    /// [`FormatError::AlbumIdZero`].
    pub fn remove_album(album: u64) -> Result<Self, FormatError> {
        check_album_id(album)?;
        Ok(Self {
            kind: Kind::Album,
            action: Action::Remove,
            subject: Subject::Album {
                album,
                name: String::new(),
            },
        })
    }

    /// An original added to, or removed from, an album.
    ///
    /// # Errors
    ///
    /// [`FormatError::AlbumIdZero`].
    pub fn album_member(album: u64, original: [u8; 32], set: bool) -> Result<Self, FormatError> {
        check_album_id(album)?;
        Ok(Self {
            kind: Kind::AlbumMember,
            action: if set { Action::Set } else { Action::Remove },
            subject: Subject::AlbumMember { album, original },
        })
    }

    /// Serialises the record.
    ///
    /// # Errors
    ///
    /// [`FormatError::UserSubjectMismatch`] if the subject is not the one
    /// its kind and action takes, or what a constructor reports for text or
    /// an album ID that was set directly.
    pub fn encode(&self) -> Result<Vec<u8>, FormatError> {
        let invalid = || FormatError::UserSubjectMismatch {
            kind: self.kind,
            action: self.action,
        };
        let text = |text: &str| -> Result<Vec<u8>, FormatError> {
            let text = check_text(text.to_owned())?;
            let mut out = u16::try_from(text.len())
                .expect("text is at most MAX_USER_TEXT_LEN")
                .to_le_bytes()
                .to_vec();
            out.extend_from_slice(text.as_bytes());
            Ok(out)
        };
        let album = |album: u64| -> Result<Vec<u8>, FormatError> {
            check_album_id(album)?;
            Ok(album.to_le_bytes().to_vec())
        };

        let mut out = vec![self.kind.to_u8(), self.action.to_u8()];
        match (&self.kind, self.action, &self.subject) {
            (Kind::Favorite, _, Subject::Favorite { original }) => out.extend_from_slice(original),
            (
                Kind::Tag,
                _,
                Subject::Tag {
                    original,
                    text: value,
                },
            ) => {
                out.extend_from_slice(original);
                out.extend_from_slice(&text(value)?);
            }
            (
                Kind::Caption,
                Action::Set,
                Subject::Caption {
                    original,
                    text: value,
                },
            ) => {
                out.extend_from_slice(original);
                out.extend_from_slice(&text(value)?);
            }
            (Kind::Album, Action::Set, Subject::Album { album: id, name }) => {
                out.extend_from_slice(&album(*id)?);
                out.extend_from_slice(&text(name)?);
            }
            (Kind::Album, Action::Remove, Subject::Album { album: id, name }) => {
                if !name.is_empty() {
                    return Err(invalid());
                }
                out.extend_from_slice(&album(*id)?);
            }
            (
                Kind::AlbumMember,
                _,
                Subject::AlbumMember {
                    album: id,
                    original,
                },
            ) => {
                out.extend_from_slice(&album(*id)?);
                out.extend_from_slice(original);
            }
            _ => return Err(invalid()),
        }
        Ok(out)
    }

    /// Parses a validated record payload.
    ///
    /// Every rule of section 13 is checked: the kind and action are known and
    /// go together, the subject is the one they take and ends exactly at the
    /// end of the payload, text is UTF-8 without NUL and within
    /// `MAX_USER_TEXT_LEN`, and an album ID is not 0.
    ///
    /// # Errors
    ///
    /// [`FormatError::InvalidUserData`].
    pub fn decode(payload: &[u8]) -> Result<Self, FormatError> {
        Self::decode_at(payload, 0)
    }

    /// [`Self::decode`], reporting any problem at `offset`.
    pub(crate) fn decode_at(payload: &[u8], offset: u64) -> Result<Self, FormatError> {
        decode(payload, offset)
    }
}

/// Text is stored as it is given: UTF-8, at most `MAX_USER_TEXT_LEN` bytes,
/// and never holding a NUL byte.
fn check_text(text: String) -> Result<String, FormatError> {
    if text.len() > MAX_USER_TEXT_LEN {
        Err(FormatError::UserTextTooLong(text.len()))
    } else if text.contains('\0') {
        Err(FormatError::UserTextHasNul)
    } else {
        Ok(text)
    }
}

fn check_album_id(album: u64) -> Result<(), FormatError> {
    if album == 0 {
        Err(FormatError::AlbumIdZero)
    } else {
        Ok(())
    }
}

/// Reads a `u16` length at `at`, then that many bytes, which must fit in
/// what is left of `payload` and not exceed `cap`.
fn take(payload: &[u8], at: usize, cap: usize) -> Result<&[u8], FormatError> {
    let len = usize::from(u16::from_le_bytes(
        payload
            .get(at..at + 2)
            .ok_or(FormatError::TooShort {
                needed: at + 2,
                got: payload.len(),
            })?
            .try_into()
            .expect("2 bytes"),
    ));
    if len > cap {
        return Err(FormatError::UserTextTooLong(len));
    }
    payload
        .get(at + 2..at + 2 + len)
        .ok_or(FormatError::TooShort {
            needed: at + 2 + len,
            got: payload.len(),
        })
}

fn decode(payload: &[u8], offset: u64) -> Result<UserRecord, FormatError> {
    let invalid = |reason: &'static str| FormatError::InvalidUserData { offset, reason };
    let (Some(&kind_byte), Some(&action_byte)) = (payload.first(), payload.get(1)) else {
        return Err(invalid("payload is shorter than the kind and action bytes"));
    };
    let kind = Kind::from_u8(kind_byte).ok_or(invalid("kind is not one this version defines"))?;
    let action =
        Action::from_u8(action_byte).ok_or(invalid("action is not one this version defines"))?;
    let body = &payload[2..];

    let hash = |at: usize| -> Result<[u8; 32], FormatError> {
        Ok(body
            .get(at..at + 32)
            .ok_or(invalid("the original's hash is shorter than 32 bytes"))?
            .try_into()
            .expect("32 bytes"))
    };
    let album_id = |at: usize| -> Result<u64, FormatError> {
        let album = u64::from_le_bytes(
            body.get(at..at + 8)
                .ok_or(invalid("the album's ID is shorter than 8 bytes"))?
                .try_into()
                .expect("8 bytes"),
        );
        if album == 0 {
            return Err(invalid("the album's ID is 0"));
        }
        Ok(album)
    };
    // A length-prefixed text that must end exactly at the end of the body.
    let text = |at: usize| -> Result<String, FormatError> {
        let bytes = take(body, at, MAX_USER_TEXT_LEN)
            .map_err(|_| invalid("text does not fit in the record"))?;
        if at + 2 + bytes.len() != body.len() {
            return Err(invalid("bytes follow the text"));
        }
        if bytes.contains(&0) {
            return Err(invalid("text contains a NUL byte"));
        }
        Ok(std::str::from_utf8(bytes)
            .map_err(|_| invalid("text is not valid UTF-8"))?
            .to_owned())
    };
    // An album's ID that is the whole rest of the body.
    let lone_album = || -> Result<u64, FormatError> {
        let album = album_id(0)?;
        if body.len() != 8 {
            return Err(invalid("bytes follow the album's ID"));
        }
        Ok(album)
    };

    let subject = match (kind, action) {
        (Kind::Favorite, _) => {
            if body.len() != 32 {
                return Err(invalid("the subject is not the original's hash"));
            }
            Subject::Favorite { original: hash(0)? }
        }
        (Kind::Tag, _) => Subject::Tag {
            original: hash(0)?,
            text: text(32)?,
        },
        // A caption is always set: an empty one removes it.
        (Kind::Caption, Action::Set) => Subject::Caption {
            original: hash(0)?,
            text: text(32)?,
        },
        (Kind::Album, Action::Set) => Subject::Album {
            album: album_id(0)?,
            name: text(8)?,
        },
        (Kind::Album, Action::Remove) => Subject::Album {
            album: lone_album()?,
            name: String::new(),
        },
        (Kind::AlbumMember, _) => {
            if body.len() != 40 {
                return Err(invalid("the subject is not an album's ID and a hash"));
            }
            Subject::AlbumMember {
                album: album_id(0)?,
                original: hash(8)?,
            }
        }
        (Kind::Caption, Action::Remove) => {
            return Err(invalid("a caption is set, and an empty caption removes it"));
        }
    };
    Ok(UserRecord {
        kind,
        action,
        subject,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::constants::MAX_USER_TEXT_LEN;

    const HASH: [u8; 32] = [7u8; 32];

    fn bytes(parts: &[&[u8]]) -> Vec<u8> {
        let mut v = Vec::new();
        for part in parts {
            v.extend_from_slice(part);
        }
        v
    }

    #[test]
    fn every_record_round_trips() {
        let records = [
            UserRecord::tag(HASH, "Paris").expect("tag"),
            UserRecord::untag(HASH, "Paris").expect("untag"),
            UserRecord::favorite(HASH, true),
            UserRecord::favorite(HASH, false),
            UserRecord::caption(HASH, "the whole family").expect("caption"),
            UserRecord::caption(HASH, "").expect("empty caption"),
            UserRecord::album(9, "Trip 2019").expect("album"),
            UserRecord::remove_album(9).expect("remove album"),
            UserRecord::album_member(9, HASH, true).expect("member"),
            UserRecord::album_member(9, HASH, false).expect("not a member"),
        ];
        for record in &records {
            let payload = record.encode().expect("encode");
            assert_eq!(UserRecord::decode(&payload).as_ref(), Ok(record));
        }
    }

    #[test]
    fn encoded_layout_is_stable() {
        let encode = |record: &UserRecord| record.encode().expect("encode");
        assert_eq!(
            encode(&UserRecord::favorite(HASH, true)),
            bytes(&[&[2, 1], &HASH])
        );
        assert_eq!(
            encode(&UserRecord::favorite(HASH, false)),
            bytes(&[&[2, 2], &HASH])
        );
        assert_eq!(
            encode(&UserRecord::tag(HASH, "Paris").expect("tag")),
            bytes(&[&[1, 1], &HASH, &[5, 0], b"Paris"])
        );
        assert_eq!(
            encode(&UserRecord::untag(HASH, "Paris").expect("untag")),
            bytes(&[&[1, 2], &HASH, &[5, 0], b"Paris"])
        );
        assert_eq!(
            encode(&UserRecord::caption(HASH, "A").expect("caption")),
            bytes(&[&[3, 1], &HASH, &[1, 0], b"A"])
        );
        assert_eq!(
            encode(&UserRecord::caption(HASH, "").expect("caption")),
            bytes(&[&[3, 1], &HASH, &[0, 0]])
        );
        assert_eq!(
            encode(&UserRecord::album(9, "A").expect("album")),
            bytes(&[&[4, 1], &9u64.to_le_bytes(), &[1, 0], b"A"])
        );
        assert_eq!(
            encode(&UserRecord::remove_album(9).expect("album")),
            bytes(&[&[4, 2], &9u64.to_le_bytes()])
        );
        assert_eq!(
            encode(&UserRecord::album_member(9, HASH, false).expect("member")),
            bytes(&[&[5, 2], &9u64.to_le_bytes(), &HASH])
        );
    }

    #[test]
    fn constructors_and_encode_refuse_what_the_spec_forbids() {
        assert_eq!(
            UserRecord::album(0, "A").err(),
            Some(FormatError::AlbumIdZero)
        );
        assert_eq!(
            UserRecord::remove_album(0).err(),
            Some(FormatError::AlbumIdZero)
        );
        assert_eq!(
            UserRecord::album_member(0, HASH, true).err(),
            Some(FormatError::AlbumIdZero)
        );
        assert_eq!(
            UserRecord::tag(HASH, "a\0b").err(),
            Some(FormatError::UserTextHasNul)
        );
        assert_eq!(
            UserRecord::caption(HASH, "x".repeat(MAX_USER_TEXT_LEN + 1)).err(),
            Some(FormatError::UserTextTooLong(MAX_USER_TEXT_LEN + 1))
        );
        assert!(
            UserRecord::caption(HASH, "x".repeat(MAX_USER_TEXT_LEN)).is_ok(),
            "the cap itself is allowed"
        );

        // A subject that is not the one its kind and action takes.
        let mut record = UserRecord::favorite(HASH, true);
        record.kind = Kind::Tag;
        assert_eq!(
            record.encode().err(),
            Some(FormatError::UserSubjectMismatch {
                kind: Kind::Tag,
                action: Action::Set
            })
        );
        let mut record = UserRecord::caption(HASH, "A").expect("caption");
        record.action = Action::Remove;
        assert!(record.encode().is_err());
        let mut record = UserRecord::remove_album(3).expect("album");
        record.subject = Subject::Album {
            album: 3,
            name: "still named".into(),
        };
        assert!(record.encode().is_err());
        // An album ID of 0 set directly.
        let mut record = UserRecord::album_member(1, HASH, true).expect("member");
        let Subject::AlbumMember { original, .. } = record.subject else {
            unreachable!("built as a member");
        };
        record.subject = Subject::AlbumMember { album: 0, original };
        assert_eq!(record.encode().err(), Some(FormatError::AlbumIdZero));
    }

    #[test]
    fn decode_refuses_every_truncation_and_survives_every_bit_flip() {
        let good = UserRecord::tag(HASH, "Paris")
            .expect("tag")
            .encode()
            .expect("encode");
        for cut in 0..good.len() {
            assert!(UserRecord::decode(&good[..cut]).is_err(), "cut at {cut}");
        }
        let mut longer = good.clone();
        longer.push(0);
        assert!(UserRecord::decode(&longer).is_err());
        for i in 0..good.len() {
            for bit in 0..8 {
                let mut bad = good.clone();
                bad[i] ^= 1 << bit;
                // An error, or another well-formed record. Never a panic.
                let _ = UserRecord::decode(&bad);
            }
        }
    }

    #[test]
    fn decode_names_what_is_wrong() {
        let reason = |payload: &[u8]| match UserRecord::decode(payload) {
            Err(FormatError::InvalidUserData { reason, .. }) => reason.to_owned(),
            Err(err) => format!("wrong error: {err}"),
            Ok(record) => format!("accepted: {record:?}"),
        };
        assert!(reason(&[]).contains("shorter"));
        assert!(reason(&[1]).contains("shorter"));
        assert_eq!(reason(&[0, 1]), "kind is not one this version defines");
        assert_eq!(reason(&[6, 1]), "kind is not one this version defines");
        assert_eq!(reason(&[1, 0]), "action is not one this version defines");
        assert_eq!(reason(&[1, 3]), "action is not one this version defines");
        assert_eq!(
            reason(&[3, 2]),
            "a caption is set, and an empty caption removes it"
        );

        assert_eq!(
            reason(&bytes(&[&[2, 1], &HASH, &[0]])),
            "the subject is not the original's hash"
        );
        assert_eq!(
            reason(&bytes(&[&[5, 1], &9u64.to_le_bytes()])),
            "the subject is not an album's ID and a hash"
        );
        assert_eq!(reason(&bytes(&[&[4, 2], &[0u8; 8]])), "the album's ID is 0");
        assert_eq!(
            reason(&bytes(&[&[4, 2], &9u64.to_le_bytes(), &[0]])),
            "bytes follow the album's ID"
        );

        // Text that is not UTF-8, holds NUL, is followed by bytes, or is
        // declared longer than the cap or than the payload.
        let text_case =
            |length: u16, tail: &[u8]| bytes(&[&[1, 1], &HASH, &length.to_le_bytes(), tail]);
        assert_eq!(reason(&text_case(1, &[0xff])), "text is not valid UTF-8");
        assert_eq!(reason(&text_case(1, &[0])), "text contains a NUL byte");
        assert_eq!(reason(&text_case(1, b"ab")), "bytes follow the text");
        assert_eq!(
            reason(&text_case((MAX_USER_TEXT_LEN + 1) as u16, &[0; 8])),
            "text does not fit in the record"
        );
        assert_eq!(
            reason(&text_case(200, b"short")),
            "text does not fit in the record"
        );
    }

    #[test]
    fn kind_and_action_bytes() {
        for byte in 0u8..=255 {
            assert_eq!(Kind::from_u8(byte).is_some(), (1..=5).contains(&byte));
            assert_eq!(Action::from_u8(byte).is_some(), (1..=2).contains(&byte));
        }
        for kind in [
            Kind::Tag,
            Kind::Favorite,
            Kind::Caption,
            Kind::Album,
            Kind::AlbumMember,
        ] {
            assert_eq!(Kind::from_u8(kind.to_u8()), Some(kind));
        }
        for action in [Action::Set, Action::Remove] {
            assert_eq!(Action::from_u8(action.to_u8()), Some(action));
        }
        assert_eq!(Kind::AlbumMember.to_string(), "album member");
        assert_eq!(Action::Remove.to_string(), "remove");
    }
}
