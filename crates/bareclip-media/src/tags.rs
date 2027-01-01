//! Reads the tags in files. Old files often hold words that aren't UTF-8, which FFmpeg passes on
//! as they are and `ffmpeg-next` takes to be UTF-8 without looking. Rust's text has to be, so
//! tags are read here instead.

use std::{borrow::Cow, ffi::CStr};

use ffmpeg_next::{ChapterMut, Dictionary, DictionaryRef, ffi};

/// Every tag's name and value, with the bytes the file has.
pub(crate) fn entries<'a>(
    metadata: &'a DictionaryRef<'a>,
) -> impl Iterator<Item = (&'a CStr, &'a CStr)> {
    let mut last: *const ffi::AVDictionaryEntry = std::ptr::null();
    std::iter::from_fn(move || {
        // SAFETY: the tags are borrowed for as long as this is used, and `last` is one of them,
        // or null to start with.
        last = unsafe { ffi::av_dict_iterate(metadata.as_ptr(), last) };
        // SAFETY: a tag's name and value are nul-terminated, and live as long as the tags.
        unsafe { last.as_ref() }
            .map(|entry| unsafe { (CStr::from_ptr(entry.key), CStr::from_ptr(entry.value)) })
    })
    .fuse()
}

/// A tag's value with the bytes the file has, ignoring case in its name.
pub(crate) fn raw_tag<'a>(metadata: &'a DictionaryRef<'a>, name: &str) -> Option<&'a CStr> {
    entries(metadata)
        .find(|(key, _)| is_named(key, name))
        .map(|(_, value)| value)
}

/// A tag's value to show, with a mark in place of anything that isn't UTF-8.
pub(crate) fn tag(metadata: &DictionaryRef, name: &str) -> Option<String> {
    raw_tag(metadata, name)
        .map(CStr::to_string_lossy)
        .map(Cow::into_owned)
}

pub(crate) fn is_named(key: &CStr, name: &str) -> bool {
    key.to_bytes().eq_ignore_ascii_case(name.as_bytes())
}

/// The tags whose names `keep` agrees to, with the bytes the file has.
pub(crate) fn copy_of(
    metadata: &DictionaryRef,
    keep: impl Fn(&CStr) -> bool,
) -> Dictionary<'static> {
    let mut copy = std::ptr::null_mut();
    for (key, value) in entries(metadata).filter(|(key, _)| keep(key)) {
        // SAFETY: both are nul-terminated, and FFmpeg copies them.
        unsafe { ffi::av_dict_set(&mut copy, key.as_ptr(), value.as_ptr(), 0) };
    }
    // SAFETY: nothing else has these tags, so they are the dictionary's to free.
    unsafe { Dictionary::own(copy) }
}

/// Names a chapter with the bytes given.
pub(crate) fn set_title(chapter: &mut ChapterMut, title: &CStr) {
    // SAFETY: the chapter is live, and FFmpeg copies the title.
    unsafe {
        ffi::av_dict_set(
            &mut (*chapter.as_mut_ptr()).metadata,
            c"title".as_ptr(),
            title.as_ptr(),
            0,
        );
    }
}
