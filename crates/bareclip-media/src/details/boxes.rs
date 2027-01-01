//! Changing the tags of an MP4, MOV or M4A, which is made of boxes inside boxes. FFmpeg writes
//! only the boxes it knows and drops the rest, such as a phone's make and model, a 360-degree
//! camera's or a song's volume levels, so the file is copied byte for byte instead and only the
//! tag's own box in the header changes. The picture and sound never move, because the header says
//! where each piece of them is.

use std::{
    ffi::CString,
    fs::File,
    io::{self, Read, Seek, SeekFrom, Write},
    path::Path,
    sync::atomic::{AtomicBool, Ordering},
    time::{SystemTime, UNIX_EPOCH},
};

use ffmpeg_next::ffi;

use super::TagChanges;
use crate::error::MediaError;

/// A larger header than this isn't a real one: ten hours of video need about 50 MB.
const LARGEST_HEADER: u64 = 512 << 20;
/// More boxes than this in a row aren't a real file either.
const MOST_BOXES: usize = 1_000_000;
/// MP4 counts seconds from 1904, which is this long before 1970.
const FROM_1904: u64 = 2_082_844_800;
/// The boxes around each of the boxes that hold times, from the header in.
const AROUND_TIMES: &[&[u8; 4]] = &[b"trak", b"mdia"];

const ODD: MediaError = MediaError::CannotChangeTags(
    "It is laid out in a way BareClip doesn't know, so something in it could be lost.",
);
const NO_SUCH_DATE: MediaError = MediaError::CannotChangeTags("It can't hold that date.");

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

/// Boxes laid end to end.
struct Boxes {
    list: Vec<Atom>,
    /// The four zeros QuickTime ends some lists with, or nothing.
    end: Vec<u8>,
}

/// The boxes in `bytes`, or `None` if they don't add up.
fn split(mut bytes: &[u8]) -> Option<Boxes> {
    let mut list = Vec::new();
    while !bytes.is_empty() && bytes != [0; 4] {
        let size = u32::from_be_bytes(bytes.get(..4)?.try_into().ok()?) as usize;
        let kind = bytes.get(4..8)?.try_into().ok()?;
        list.push(Atom {
            kind,
            body: bytes.get(8..size)?.to_vec(),
        });
        bytes = &bytes[size..];
    }
    Some(Boxes {
        list,
        end: bytes.to_vec(),
    })
}

fn join(boxes: &Boxes) -> Option<Vec<u8>> {
    let mut bytes = join_list(&boxes.list)?;
    bytes.extend(&boxes.end);
    Some(bytes)
}

fn join_list(list: &[Atom]) -> Option<Vec<u8>> {
    let mut bytes = Vec::new();
    for atom in list {
        bytes.extend(u32::try_from(atom.body.len() + 8).ok()?.to_be_bytes());
        bytes.extend(atom.kind);
        bytes.extend(&atom.body);
    }
    Some(bytes)
}

/// A `meta` box's parts, after the four bytes MP4 starts it with and QuickTime doesn't.
fn split_meta(body: &[u8]) -> Option<(&[u8], Boxes)> {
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
    let names = split(keys.get(8..)?)?.list;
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
            parts.list.iter().any(|part| {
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
        parts.list.retain(|part| !kinds.contains(&&part.kind));
        for part in parts.list.iter_mut().filter(|part| &part.kind == b"meta") {
            remove(part, name, kinds)?;
        }
        atom.body = join(&parts)?;
        return Some(());
    }
    let (start, mut parts) = split_meta(&atom.body)?;
    let places = match parts.list.iter().find(|part| &part.kind == b"keys") {
        Some(keys) => places_of(name, &keys.body)?,
        None => Vec::new(),
    };
    let itunes = is_itunes(&parts.list);
    for list in parts.list.iter_mut().filter(|part| &part.kind == b"ilst") {
        let mut items = split(&list.body)?;
        items.list.retain(|item| {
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

/// Adds the artist where programs look for it: in the list iTunes made if the file has one or is
/// an MP4 or M4A, and otherwise as plain words, as a MOV keeps it.
fn add_artist(header: &mut Vec<Atom>, artist: &str, quicktime: bool) -> Option<()> {
    if !header.iter().any(|atom| &atom.kind == b"udta") {
        header.push(Atom::new(b"udta", Vec::new()));
    }
    let user = header.iter_mut().find(|atom| &atom.kind == b"udta")?;
    let mut parts = split(&user.body)?;
    // The 1 says it is text.
    let data = [b"\0\0\0\x01\0\0\0\0", artist.as_bytes()].concat();
    let item = Atom::new(ARTIST[0], join_list(&[Atom::new(b"data", data)])?);
    let itunes = parts.list.iter_mut().find(|part| {
        &part.kind == b"meta"
            && split_meta(&part.body).is_some_and(|(_, parts)| {
                is_itunes(&parts.list) && parts.list.iter().any(|part| &part.kind == b"ilst")
            })
    });
    if let Some(meta) = itunes {
        let (start, mut held) = split_meta(&meta.body)?;
        let list = held.list.iter_mut().find(|part| &part.kind == b"ilst")?;
        list.body.extend(join_list(&[item])?);
        meta.body = [start, &join(&held)?].concat();
    } else if quicktime {
        // The length, and a language of none.
        let mut words = u16::try_from(artist.len()).ok()?.to_be_bytes().to_vec();
        words.extend([0x55, 0xc4]);
        words.extend(artist.as_bytes());
        parts.list.push(Atom::new(ARTIST[0], words));
    } else {
        let held = join_list(&[
            Atom::new(b"hdlr", ITUNES_HANDLER.to_vec()),
            Atom::new(b"ilst", join_list(&[item])?),
        ])?;
        // First, because Windows reads only the first.
        let meta = Atom::new(b"meta", [&[0; 4], &held[..]].concat());
        parts.list.insert(0, meta);
    }
    user.body = join(&parts)?;
    Some(())
}

/// The seconds from 1904 to a moment as FFmpeg writes it, or 0, which stands for none, if it is
/// empty.
fn seconds_from_1904(moment: &str) -> Result<u64, MediaError> {
    if moment.trim().is_empty() {
        return Ok(0);
    }
    let text = CString::new(moment.trim()).map_err(|_| NO_SUCH_DATE)?;
    let mut since_1970 = 0;
    // SAFETY: the text ends in a nul and outlives the call, and the count is a local.
    if unsafe { ffi::av_parse_time(&mut since_1970, text.as_ptr(), 0) } < 0 {
        return Err(NO_SUCH_DATE);
    }
    let seconds = since_1970.div_euclid(1_000_000) + FROM_1904 as i64;
    match u64::try_from(seconds) {
        Ok(seconds) if seconds > 0 => Ok(seconds),
        _ => Err(NO_SUCH_DATE),
    }
}

/// The creation and modification times at the start of an `mvhd`, `tkhd` or `mdhd` box, which
/// keeps each in four bytes or, in its second version, eight.
fn times_in(body: &[u8]) -> Option<[u64; 2]> {
    let short = |at: usize| {
        let time = body.get(at..at + 4)?.try_into().ok()?;
        Some(u64::from(u32::from_be_bytes(time)))
    };
    let long = |at: usize| Some(u64::from_be_bytes(body.get(at..at + 8)?.try_into().ok()?));
    match body.first()? {
        0 => Some([short(4)?, short(8)?]),
        1 => Some([long(4)?, long(12)?]),
        _ => None,
    }
}

/// Writes one of those times, the creation time being the first.
fn set_time(body: &mut [u8], which: usize, seconds: u64) -> Result<(), MediaError> {
    let time = match body.first() {
        Some(0) => u32::try_from(seconds)
            .map_err(|_| NO_SUCH_DATE)?
            .to_be_bytes()
            .to_vec(),
        Some(1) => seconds.to_be_bytes().to_vec(),
        _ => return Err(ODD),
    };
    let at = 4 + which * time.len();
    let place = body.get_mut(at..at + time.len()).ok_or(ODD)?;
    place.copy_from_slice(&time);
    Ok(())
}

/// Sets every creation time in the header's own boxes, and in the boxes of its tracks. Gives the
/// latest modification time.
fn set_creation_times(
    boxes: &mut [Atom],
    around: &[&[u8; 4]],
    seconds: u64,
) -> Result<u64, MediaError> {
    let mut latest = 0;
    for atom in boxes {
        if matches!(&atom.kind, b"mvhd" | b"tkhd" | b"mdhd") {
            let [_, modified] = times_in(&atom.body).ok_or(ODD)?;
            latest = latest.max(modified);
            set_time(&mut atom.body, 0, seconds)?;
        } else if let Some((first, rest)) = around.split_first()
            && atom.kind == **first
        {
            let mut parts = split(&atom.body).ok_or(ODD)?;
            latest = latest.max(set_creation_times(&mut parts.list, rest, seconds)?);
            atom.body = join(&parts).ok_or(ODD)?;
        }
    }
    Ok(latest)
}

/// Changes the creation time everywhere the header's own boxes hold it.
fn change_creation_time(header: &mut [Atom], seconds: u64) -> Result<(), MediaError> {
    let modified = set_creation_times(header, AROUND_TIMES, seconds)?;
    if (1..FROM_1904).contains(&seconds) && modified < FROM_1904 {
        // With no time from 1970 on, this one would be taken for a camera's count from 1970, so
        // when the file was last changed, which is now, says which count it is.
        let now = SystemTime::now().duration_since(UNIX_EPOCH);
        let now = FROM_1904 + now.map_or(0, |since_1970| since_1970.as_secs());
        let mut movie = header.iter_mut().filter(|atom| &atom.kind == b"mvhd");
        let movie = movie.next().ok_or(ODD)?;
        set_time(&mut movie.body, 1, now.min(u64::from(u32::MAX)))?;
    }
    Ok(())
}

/// The whole header box again, from what the old one holds, with only the changes made.
fn changed_header(
    held: &[u8],
    changes: &TagChanges,
    quicktime: bool,
) -> Result<Vec<u8>, MediaError> {
    let mut header = split(held).ok_or(ODD)?;
    let has = |kind: &[u8; 4]| header.list.iter().any(|atom| &atom.kind == kind);
    // Without the first it isn't a header, and the others stand for one kept another way.
    if !has(b"mvhd") || has(b"cmov") || has(b"rmra") {
        return Err(ODD);
    }
    let mut take_out = |name: &str, kinds: &[&[u8; 4]]| {
        header
            .list
            .iter_mut()
            .filter(|atom| matches!(&atom.kind, b"udta" | b"meta"))
            .try_for_each(|atom| remove(atom, name, kinds))
            .ok_or(ODD)
    };
    if changes.creation_time.is_some() {
        take_out("creation_time", &[])?;
    }
    if changes.artist.is_some() {
        take_out("artist", &ARTIST)?;
    }
    if let Some(moment) = &changes.creation_time {
        change_creation_time(&mut header.list, seconds_from_1904(moment)?)?;
    }
    if let Some(artist) = &changes.artist
        && !artist.trim().is_empty()
    {
        add_artist(&mut header.list, artist.trim(), quicktime).ok_or(ODD)?;
    }
    join(&header)
        .and_then(|body| join_list(&[Atom::new(b"moov", body)]))
        .ok_or(ODD)
}

/// Where a file's header is.
struct Layout {
    header: u64,
    /// How much of the header's box comes before what it holds.
    before: u64,
    header_end: u64,
    /// Where the empty room right after the header ends.
    room_end: u64,
    end: u64,
    /// Where the last box starts, if it says only that it runs to the end of the file.
    unsized_last: Option<u64>,
    /// Where each piece of a file written in pieces starts, as recordings are.
    pieces: Vec<u64>,
    /// Whether everything around the header is of a kind known to hold no places in the file, or
    /// only ones that can be found and moved.
    movable: bool,
}

impl Layout {
    fn room(&self) -> u64 {
        self.room_end - self.header
    }

    /// Whether a header fits where the old one is, with what is left over big enough for a box.
    fn fits(&self, length: u64) -> bool {
        length == self.room() || length + 8 <= self.room()
    }
}

fn is_empty(file: &mut File, length: u64) -> io::Result<bool> {
    let mut held = vec![0; length as usize];
    file.read_exact(&mut held)?;
    Ok(held.iter().all(|byte| *byte == 0))
}

/// Goes through a file's outermost boxes, refusing one that doesn't add up to its last byte.
fn read_layout(file: &mut File) -> Result<Layout, MediaError> {
    let end = file.metadata()?.len();
    let mut layout = None;
    let mut unsized_last = None;
    let mut pieces = Vec::new();
    let mut movable = true;
    let mut at = 0;
    for _ in 0..MOST_BOXES {
        // A recording cut short can end partway through a piece.
        let cut_short = !pieces.is_empty() && end - at < 8;
        if at == end || cut_short {
            let mut layout: Layout = layout.ok_or(ODD)?;
            layout.unsized_last = unsized_last;
            layout.pieces = pieces;
            layout.movable = movable;
            return Ok(layout);
        }
        if end - at < 8 {
            return Err(ODD);
        }
        file.seek(SeekFrom::Start(at))?;
        let mut start = [0; 8];
        file.read_exact(&mut start)?;
        let [a, b, c, d, kind @ ..] = start;
        let mut before = 8;
        let size = match u32::from_be_bytes([a, b, c, d]) {
            0 if matches!(&kind, b"mdat" | b"moov") => {
                unsized_last = Some(at);
                end - at
            }
            1 if end - at >= 16 => {
                let mut long = [0; 8];
                file.read_exact(&mut long)?;
                before = 16;
                u64::from_be_bytes(long)
            }
            size => u64::from(size),
        };
        let size = if size > end - at && !pieces.is_empty() {
            end - at
        } else {
            size
        };
        if size < before || size > end - at {
            return Err(ODD);
        }
        movable &= match &kind {
            b"ftyp" | b"styp" | b"free" | b"skip" | b"wide" | b"moov" => true,
            b"moof" | b"mdat" | b"mfra" | b"sidx" => layout.is_some(),
            _ => false,
        };
        match (&kind, &mut layout) {
            (b"moof", _) => pieces.push(at),
            (b"moov", None) if size <= LARGEST_HEADER => {
                layout = Some(Layout {
                    header: at,
                    before,
                    header_end: at + size,
                    room_end: at + size,
                    end,
                    unsized_last: None,
                    pieces: Vec::new(),
                    movable: false,
                });
            }
            (b"moov", _) => return Err(ODD),
            // Some cameras keep places in boxes marked as free, so only empty ones are room.
            (b"free" | b"skip", Some(layout))
                if layout.room_end == at
                    && size <= LARGEST_HEADER
                    && is_empty(file, size - before)? =>
            {
                layout.room_end = at + size;
            }
            _ => {}
        }
        at += size;
    }
    Err(ODD)
}

/// The box at a place in a file, which ends by `end`: its kind, and where what it holds starts and
/// ends.
fn box_at(file: &mut File, at: u64, end: u64) -> Option<([u8; 4], u64, u64)> {
    file.seek(SeekFrom::Start(at)).ok()?;
    let mut start = [0; 8];
    file.read_exact(&mut start).ok()?;
    let [a, b, c, d, kind @ ..] = start;
    let mut before = 8;
    let size = match u32::from_be_bytes([a, b, c, d]) {
        0 => end.checked_sub(at)?,
        1 => {
            let mut long = [0; 8];
            file.read_exact(&mut long).ok()?;
            before = 16;
            u64::from_be_bytes(long)
        }
        size => u64::from(size),
    };
    let next = at.checked_add(size).filter(|next| *next <= end)?;
    (size >= before).then_some((kind, at + before, next))
}

/// Every box of one kind among those from one place to another: where what it holds starts and
/// ends.
fn all_of(file: &mut File, kind: &[u8; 4], mut at: u64, end: u64) -> Vec<(u64, u64)> {
    let mut found = Vec::new();
    for _ in 0..MOST_BOXES {
        if at >= end {
            break;
        }
        let Some((held, from, next)) = box_at(file, at, end) else {
            break;
        };
        if &held == kind {
            found.push((from, next));
        }
        at = next;
    }
    found
}

/// The times in every box of one kind among those from one place to another.
fn times_of(file: &mut File, kind: &[u8; 4], from: u64, end: u64) -> Vec<[u64; 2]> {
    let mut times = Vec::new();
    for (from, end) in all_of(file, kind, from, end) {
        let mut body = vec![0; (end - from).min(20) as usize];
        if file.seek(SeekFrom::Start(from)).is_ok() && file.read_exact(&mut body).is_ok() {
            times.extend(times_in(&body));
        }
    }
    times
}

/// When a file's header says it was made, as FFmpeg writes moments.
///
/// The times count from 1904, but some cameras count from 1970. FFmpeg takes any that would be
/// before 1970 for one of those, which gives a real one of 1965 as 2031. Here one time from 1970
/// on, such as when the file was last changed, is enough to say that they all count from 1904.
pub fn creation_time(path: &Path) -> Option<String> {
    let mut file = File::open(path).ok()?;
    let end = file.metadata().ok()?.len();
    let mut at = 0;
    let (from, end) = (0..MOST_BOXES).find_map(|_| match box_at(&mut file, at, end) {
        Some((kind, from, next)) if &kind == b"moov" => Some(Some((from, next))),
        Some((_, _, next)) => {
            at = next;
            None
        }
        None => Some(None),
    })??;
    let mut times = times_of(&mut file, b"mvhd", from, end);
    let [made, _] = *times.first()?;
    for (from, end) in all_of(&mut file, b"trak", from, end) {
        times.extend(times_of(&mut file, b"tkhd", from, end));
        for (from, end) in all_of(&mut file, b"mdia", from, end) {
            times.extend(times_of(&mut file, b"mdhd", from, end));
        }
    }
    let from_1904 = times.iter().flatten().any(|time| *time >= FROM_1904);
    match made {
        0 => None,
        made if from_1904 => moment_text(made),
        made => moment_text(made.checked_add(FROM_1904)?),
    }
}

/// A count of seconds from 1904 as FFmpeg writes a moment, up to the year 9999.
fn moment_text(seconds: u64) -> Option<String> {
    let (mut days, second) = (seconds / 86_400, seconds % 86_400);
    let mut year = 1904;
    loop {
        let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
        if days < 365 + u64::from(leap) {
            let february = 28 + u64::from(leap);
            let mut month = 1;
            for length in [31, february, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31] {
                if days < length {
                    break;
                }
                days -= length;
                month += 1;
            }
            return Some(format!(
                "{year:04}-{month:02}-{:02}T{:02}:{:02}:{:02}.000000Z",
                days + 1,
                second / 3600,
                second / 60 % 60,
                second % 60
            ));
        }
        days -= 365 + u64::from(leap);
        year += 1;
        if year > 9999 {
            return None;
        }
    }
}

/// Writes a copy of a file, the same byte for byte but for the tags being changed.
pub fn copy_with_tags(
    source: &Path,
    copy: &Path,
    changes: &TagChanges,
    quicktime: bool,
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(f32),
) -> Result<(), MediaError> {
    let mut from = File::open(source)?;
    let layout = read_layout(&mut from)?;
    let mut held = vec![0; (layout.header_end - layout.header - layout.before) as usize];
    from.seek(SeekFrom::Start(layout.header + layout.before))?;
    from.read_exact(&mut held)?;
    let header = changed_header(&held, changes, quicktime)?;

    let mut to = File::create(copy)?;
    let mut copied = 0;
    let mut copy_part = |to: &mut File, start: u64, end: u64| -> Result<(), MediaError> {
        from.seek(SeekFrom::Start(start))?;
        let mut piece = vec![0; 1 << 20];
        let mut at = start;
        while at < end {
            if cancel.load(Ordering::Relaxed) {
                return Err(MediaError::Cancelled);
            }
            let length = piece.len().min((end - at) as usize);
            from.read_exact(&mut piece[..length])?;
            to.write_all(&piece[..length])?;
            at += length as u64;
            copied += length as u64;
            progress((copied as f64 / layout.end as f64).min(1.0) as f32);
        }
        Ok(())
    };
    if layout.pieces.is_empty() || layout.fits(header.len() as u64) {
        copy_part(&mut to, 0, layout.end)?;
        place_header(&mut to, &layout, &header)?;
    } else {
        // The header has to come before the pieces, so they all move to make room for it.
        let by = header.len() as i64 - (layout.header_end - layout.header) as i64;
        let places = moved_places(&mut File::open(source)?, &layout, &held, by)?;
        copy_part(&mut to, 0, layout.header)?;
        to.write_all(&header)?;
        copy_part(&mut to, layout.header_end, layout.end)?;
        for (at, place) in places {
            to.seek(SeekFrom::Start(at.saturating_add_signed(by)))?;
            to.write_all(&place)?;
        }
    }
    progress(1.0);
    Ok(())
}

/// Whether a header's boxes say where nothing is, as they do when it is all in the pieces.
fn points_nowhere(boxes: &[Atom], around: &[&[u8; 4]]) -> Option<bool> {
    for atom in boxes {
        if matches!(&atom.kind, b"stco" | b"co64") {
            if atom.body.get(4..8)? != [0; 4] {
                return Some(false);
            }
        } else if let Some((first, rest)) = around.split_first()
            && atom.kind == **first
            && !points_nowhere(&split(&atom.body)?.list, rest)?
        {
            return Some(false);
        }
    }
    Some(true)
}

/// Everything in a file written in pieces that says where a piece is, as it has to be once they
/// have all moved by so many bytes: where it is in the file, and what goes there. Refuses a file
/// holding anything that might say so in a way not known here.
fn moved_places(
    file: &mut File,
    layout: &Layout,
    held: &[u8],
    by: i64,
) -> Result<Vec<(u64, Vec<u8>)>, MediaError> {
    let header = split(held).ok_or(ODD)?.list;
    let known = header.iter().all(|atom| match &atom.kind {
        b"mvhd" | b"iods" | b"trak" | b"mvex" | b"udta" | b"free" | b"skip" => true,
        b"meta" => split_meta(&atom.body)
            .is_some_and(|(_, parts)| parts.list.iter().all(|part| &part.kind != b"iloc")),
        _ => false,
    });
    let around: &[&[u8; 4]] = &[b"trak", b"mdia", b"minf", b"stbl"];
    if !layout.movable || !known || points_nowhere(&header, around) != Some(true) {
        return Err(ODD);
    }
    let moved = |place: u64| {
        let found = layout.pieces.binary_search(&place);
        found
            .map(|_| place.saturating_add_signed(by))
            .map_err(|_| ODD)
    };
    let mut places = Vec::new();
    for piece in &layout.pieces {
        let Some((_, from, end)) = box_at(file, *piece, layout.end) else {
            // The last of a recording cut short, which nothing can read.
            continue;
        };
        for (from, end) in all_of(file, b"traf", from, end) {
            for (from, _) in all_of(file, b"tfhd", from, end) {
                let mut start = [0; 16];
                file.seek(SeekFrom::Start(from))?;
                file.read_exact(&mut start)?;
                let [_, _, _, flags, _, _, _, _, place @ ..] = start;
                // Some say where their piece is in the file, and the rest count from its start.
                if flags & 1 != 0 {
                    let place = moved(u64::from_be_bytes(place))?;
                    places.push((from + 8, place.to_be_bytes().to_vec()));
                }
            }
        }
    }
    // The list of pieces at the end, for jumping about.
    for (from, end) in all_of(file, b"mfra", layout.header_end, layout.end) {
        for (from, end) in all_of(file, b"tfra", from, end) {
            if end - from > LARGEST_HEADER {
                return Err(ODD);
            }
            let mut list = vec![0; (end - from) as usize];
            file.seek(SeekFrom::Start(from))?;
            file.read_exact(&mut list)?;
            move_list(&mut list, moved)?;
            places.push((from, list));
        }
    }
    Ok(places)
}

/// Moves every place in a `tfra` box: a time and a place for each piece, then numbers of one to
/// four bytes each.
fn move_list(
    list: &mut [u8],
    moved: impl Fn(u64) -> Result<u64, MediaError>,
) -> Result<(), MediaError> {
    let number = |list: &[u8], at: usize| {
        let bytes = list.get(at..at + 4).and_then(|four| four.try_into().ok());
        bytes.map(u32::from_be_bytes).ok_or(ODD)
    };
    let wide = match list.first() {
        Some(0) => 4,
        Some(1) => 8,
        _ => return Err(ODD),
    };
    let sizes = number(list, 8)? as usize;
    let numbers = (sizes >> 4 & 3) + (sizes >> 2 & 3) + (sizes & 3) + 3;
    for entry in 0..number(list, 12)? as usize {
        let at = 16 + entry * (wide * 2 + numbers) + wide;
        if wide == 4 {
            let place = moved(u64::from(number(list, at)?))?;
            let place = u32::try_from(place).map_err(|_| ODD)?;
            list[at..at + 4].copy_from_slice(&place.to_be_bytes());
        } else {
            let place = u64::from(number(list, at)?) << 32 | u64::from(number(list, at + 4)?);
            list[at..at + 8].copy_from_slice(&moved(place)?.to_be_bytes());
        }
    }
    Ok(())
}

/// Puts the new header where the old one was if it fits there, so a file that can play before
/// it is all downloaded still can, and otherwise after everything else.
fn place_header(file: &mut File, layout: &Layout, header: &[u8]) -> Result<(), MediaError> {
    let length = header.len() as u64;
    let room = layout.room();
    if layout.header_end == layout.end {
        file.seek(SeekFrom::Start(layout.header))?;
        file.write_all(header)?;
        file.set_len(layout.header + length)?;
        return Ok(());
    }
    if layout.fits(length) {
        file.seek(SeekFrom::Start(layout.header))?;
        file.write_all(header)?;
        if length < room {
            let spare = vec![0; (room - length - 8) as usize];
            file.write_all(&join_list(&[Atom::new(b"free", spare)]).ok_or(ODD)?)?;
        }
        return Ok(());
    }
    if let Some(last) = layout.unsized_last {
        // Only the end of the file ended it, and that is about to move.
        let size = u32::try_from(layout.end - last).map_err(|_| ODD)?;
        file.seek(SeekFrom::Start(last))?;
        file.write_all(&size.to_be_bytes())?;
    }
    file.seek(SeekFrom::Start(layout.header + 4))?;
    file.write_all(b"free")?;
    // Left as it was, it would still hold the tag that was changed or taken away.
    let held = layout.header + layout.before;
    file.seek(SeekFrom::Start(held))?;
    io::copy(&mut io::repeat(0).take(layout.header_end - held), file)?;
    file.seek(SeekFrom::End(0))?;
    file.write_all(header)?;
    Ok(())
}
