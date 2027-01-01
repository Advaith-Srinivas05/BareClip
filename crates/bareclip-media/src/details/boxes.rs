//! The tags in the header of an MP4, MOV or M4A, which is made of boxes inside boxes. FFmpeg
//! writes only the tags it has a place for and drops the rest, such as a phone's make and model
//! or a song's volume levels, so a copy gets the boxes of the file it was made from instead,
//! with only the tags being changed written afresh.

use std::{
    fs::File,
    io::{self, Read, Seek, SeekFrom, Write},
    path::Path,
};

use super::TagChanges;

/// The names the artist goes by in the boxes FFmpeg reads as `artist`.
const ARTIST: [&[u8; 4]; 2] = [b"\xa9ART", b"\xa9aut"];

/// What goes in front of a list of tags kept the way iTunes does.
const ITUNES_HANDLER: &[u8] = b"\0\0\0\0\0\0\0\0mdirappl\0\0\0\0\0\0\0\0\0";

struct Atom {
    kind: [u8; 4],
    body: Vec<u8>,
}

impl Atom {
    fn new(kind: &[u8; 4], body: Vec<u8>) -> Self {
        Self { kind: *kind, body }
    }
}

/// The boxes laid end to end in `bytes`, or `None` if they don't add up.
fn split(mut bytes: &[u8]) -> Option<Vec<Atom>> {
    let mut atoms = Vec::new();
    // QuickTime ends some lists with four zeros.
    while !bytes.is_empty() && bytes != [0; 4] {
        let size = u32::from_be_bytes(bytes.get(..4)?.try_into().ok()?) as usize;
        let kind = bytes.get(4..8)?.try_into().ok()?;
        atoms.push(Atom {
            kind,
            body: bytes.get(8..size)?.to_vec(),
        });
        bytes = &bytes[size..];
    }
    Some(atoms)
}

fn join(atoms: &[Atom]) -> Option<Vec<u8>> {
    let mut bytes = Vec::new();
    for atom in atoms {
        bytes.extend(u32::try_from(atom.body.len() + 8).ok()?.to_be_bytes());
        bytes.extend(atom.kind);
        bytes.extend(&atom.body);
    }
    Some(bytes)
}

/// Finds a file's header, giving where it starts, what it holds and where it ends.
fn read_header(file: &mut File) -> io::Result<Option<(u64, Vec<u8>, u64)>> {
    let length = file.metadata()?.len();
    let mut at = 0;
    while at + 8 <= length {
        file.seek(SeekFrom::Start(at))?;
        let mut start = [0; 8];
        file.read_exact(&mut start)?;
        let mut size = u64::from(u32::from_be_bytes([start[0], start[1], start[2], start[3]]));
        let mut before = 8;
        if size == 1 {
            let mut long = [0; 8];
            if at + 16 > length {
                break;
            }
            file.read_exact(&mut long)?;
            size = u64::from_be_bytes(long);
            before = 16;
        } else if size == 0 {
            size = length - at;
        }
        if size < before || size > length - at {
            break;
        }
        if &start[4..] == b"moov" {
            let mut body = vec![0; (size - before) as usize];
            file.read_exact(&mut body)?;
            return Ok(Some((at, body, at + size)));
        }
        at += size;
    }
    Ok(None)
}

/// A `meta` box's parts, after the four bytes MP4 starts it with and QuickTime doesn't.
fn split_meta(body: &[u8]) -> Option<(&[u8], Vec<Atom>)> {
    let start = if body.get(4..8)? == b"hdlr" { 0 } else { 4 };
    Some((&body[..start], split(&body[start..])?))
}

/// Whether a `meta` box's parts keep tags the way iTunes does, rather than under full names.
fn is_itunes(parts: &[Atom]) -> bool {
    parts
        .iter()
        .any(|part| &part.kind == b"hdlr" && part.body.get(8..12) == Some(b"mdir"))
}

/// The places in a `meta` box's list of names, counting from 1, that hold `name`.
fn places_of(name: &str, keys: &[u8]) -> Option<Vec<u32>> {
    let names = split(keys.get(8..)?)?;
    Some(
        (1..)
            .zip(names)
            .filter(|(_, key)| key.body.eq_ignore_ascii_case(name.as_bytes()))
            .map(|(place, _)| place)
            .collect(),
    )
}

/// Whether an iTunes tag is one with a name spelled out, and that name is `name`.
fn is_named(item: &Atom, name: &str) -> bool {
    &item.kind == b"----"
        && split(&item.body).is_some_and(|parts| {
            parts.iter().any(|part| {
                &part.kind == b"name"
                    && part
                        .body
                        .get(4..)
                        .is_some_and(|spelled| spelled.eq_ignore_ascii_case(name.as_bytes()))
            })
        })
}

/// Takes a tag out of every place in a `udta` or `meta` box that holds it.
fn remove(atom: &mut Atom, name: &str, kinds: &[&[u8; 4]]) -> Option<()> {
    if &atom.kind == b"udta" {
        let mut parts = split(&atom.body)?;
        parts.retain(|part| !kinds.contains(&&part.kind));
        for part in parts.iter_mut().filter(|part| &part.kind == b"meta") {
            remove(part, name, kinds)?;
        }
        atom.body = join(&parts)?;
        return Some(());
    }
    let (start, mut parts) = split_meta(&atom.body)?;
    let places = match parts.iter().find(|part| &part.kind == b"keys") {
        Some(keys) => places_of(name, &keys.body)?,
        None => Vec::new(),
    };
    let itunes = is_itunes(&parts);
    for list in parts.iter_mut().filter(|part| &part.kind == b"ilst") {
        let mut items = split(&list.body)?;
        items.retain(|item| {
            if itunes {
                !kinds.contains(&&item.kind) && !is_named(item, name)
            } else {
                !places.contains(&u32::from_be_bytes(item.kind))
            }
        });
        list.body = join(&items)?;
    }
    atom.body = [start, &join(&parts)?].concat();
    Some(())
}

/// Adds the artist where programs look for it: as plain words in a MOV, and in the list iTunes
/// made in an MP4 or M4A.
fn add_artist(tags: &mut Vec<Atom>, artist: &str, quicktime: bool) -> Option<()> {
    if !tags.iter().any(|tag| &tag.kind == b"udta") {
        tags.push(Atom::new(b"udta", Vec::new()));
    }
    let user = tags.iter_mut().find(|tag| &tag.kind == b"udta")?;
    let mut parts = split(&user.body)?;
    if quicktime {
        // The length, and a language of none.
        let mut words = u16::try_from(artist.len()).ok()?.to_be_bytes().to_vec();
        words.extend([0x55, 0xc4]);
        words.extend(artist.as_bytes());
        parts.push(Atom::new(ARTIST[0], words));
    } else {
        // The 1 says it is text.
        let data = [b"\0\0\0\x01\0\0\0\0", artist.as_bytes()].concat();
        let item = Atom::new(ARTIST[0], join(&[Atom::new(b"data", data)])?);
        let itunes = parts.iter_mut().find(|part| {
            &part.kind == b"meta"
                && split_meta(&part.body).is_some_and(|(_, parts)| {
                    is_itunes(&parts) && parts.iter().any(|part| &part.kind == b"ilst")
                })
        });
        if let Some(meta) = itunes {
            let (start, mut held) = split_meta(&meta.body)?;
            let list = held.iter_mut().find(|part| &part.kind == b"ilst")?;
            list.body.extend(join(&[item])?);
            meta.body = [start, &join(&held)?].concat();
        } else {
            let held = join(&[
                Atom::new(b"hdlr", ITUNES_HANDLER.to_vec()),
                Atom::new(b"ilst", join(&[item])?),
            ])?;
            // First, because Windows reads only the first.
            parts.insert(0, Atom::new(b"meta", [&[0; 4], &held[..]].concat()));
        }
    }
    user.body = join(&parts)?;
    Some(())
}

/// The full names of the tags a file keeps on its tracks, such as a phone's lens. FFmpeg neither
/// reads nor writes them, so a copy can't have them.
pub fn track_tags(source: &Path) -> io::Result<Vec<String>> {
    let header = read_header(&mut File::open(source)?)?;
    let held = |atom: &Atom, kind: &[u8; 4]| -> Vec<Atom> {
        let mut parts = split(&atom.body).unwrap_or_default();
        parts.retain(|part| &part.kind == kind);
        parts
    };
    let tracks = header.and_then(|(_, body, _)| split(&body));
    Ok(tracks
        .unwrap_or_default()
        .iter()
        .filter(|atom| &atom.kind == b"trak")
        .flat_map(|track| held(track, b"meta"))
        .filter_map(|meta| Some(split_meta(&meta.body)?.1))
        .flatten()
        .filter(|part| &part.kind == b"keys")
        .filter_map(|keys| split(keys.body.get(8..)?))
        .flatten()
        .map(|key| String::from_utf8_lossy(&key.body).into_owned())
        .collect())
}

/// The copy's header with the source's tags in place of its own, or `None` if either isn't laid
/// out as expected.
fn with_tags_of(
    source: &[u8],
    copy: &[u8],
    changes: &TagChanges,
    quicktime: bool,
) -> Option<Vec<u8>> {
    let is_tags = |atom: &Atom| matches!(&atom.kind, b"udta" | b"meta");
    let mut tags = split(source)?;
    tags.retain(is_tags);
    if changes.creation_time.is_some() {
        for tag in &mut tags {
            remove(tag, "creation_time", &[])?;
        }
    }
    if let Some(artist) = &changes.artist {
        for tag in &mut tags {
            remove(tag, "artist", &ARTIST)?;
        }
        if !artist.trim().is_empty() {
            add_artist(&mut tags, artist.trim(), quicktime)?;
        }
    }
    let mut header = split(copy)?;
    header.retain(|atom| !is_tags(atom));
    header.extend(tags);
    join(&[Atom::new(b"moov", join(&header)?)])
}

/// Gives the copy the source's tags, box for box, apart from the changes. Leaves the copy as
/// FFmpeg wrote it if either file isn't laid out as expected.
pub fn carry_tags(
    source: &Path,
    copy: &Path,
    changes: &TagChanges,
    quicktime: bool,
) -> io::Result<()> {
    let Some((_, from, _)) = read_header(&mut File::open(source)?)? else {
        return Ok(());
    };
    let mut file = File::options().read(true).write(true).open(copy)?;
    let Some((at, to, end)) = read_header(&mut file)? else {
        return Ok(());
    };
    // Only a header at the end can change size without moving the picture and sound.
    if end != file.metadata()?.len() {
        return Ok(());
    }
    if let Some(header) = with_tags_of(&from, &to, changes, quicktime) {
        file.seek(SeekFrom::Start(at))?;
        file.write_all(&header)?;
        file.set_len(at + header.len() as u64)?;
    }
    Ok(())
}
