//! Reads SRT subtitle files. These come from many programs, so anything that can be understood is
//! kept and anything else is passed over.

use crate::time::{TICKS_PER_SECOND, Ticks};

/// One caption: its words, and when it shows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Cue {
    pub start: Ticks,
    pub end: Ticks,
    pub text: String,
}

/// Turns a subtitle file's bytes into text. Older files are often not UTF-8, and each byte is then
/// taken as Windows' usual Western characters, which is right far more often than not.
pub fn decode_subtitles(bytes: &[u8]) -> String {
    let from_units = |units: Vec<u16>| String::from_utf16_lossy(&units);
    match bytes {
        [0xEF, 0xBB, 0xBF, rest @ ..] => String::from_utf8_lossy(rest).into_owned(),
        [0xFF, 0xFE, rest @ ..] => from_units(
            rest.as_chunks::<2>()
                .0
                .iter()
                .map(|pair| u16::from_le_bytes(*pair))
                .collect(),
        ),
        [0xFE, 0xFF, rest @ ..] => from_units(
            rest.as_chunks::<2>()
                .0
                .iter()
                .map(|pair| u16::from_be_bytes(*pair))
                .collect(),
        ),
        _ => match std::str::from_utf8(bytes) {
            Ok(text) => text.to_owned(),
            Err(_) => bytes.iter().map(|byte| western_character(*byte)).collect(),
        },
    }
}

/// What Windows-1252 puts at 0x80 to 0x9F, such as curly quotes, dashes and the euro sign. The
/// five places it leaves empty keep their byte's own value, as do all the other bytes.
const WESTERN_80_TO_9F: [char; 32] = [
    '\u{20AC}', '\u{81}', '\u{201A}', '\u{192}', '\u{201E}', '\u{2026}', '\u{2020}', '\u{2021}',
    '\u{2C6}', '\u{2030}', '\u{160}', '\u{2039}', '\u{152}', '\u{8D}', '\u{17D}', '\u{8F}',
    '\u{90}', '\u{2018}', '\u{2019}', '\u{201C}', '\u{201D}', '\u{2022}', '\u{2013}', '\u{2014}',
    '\u{2DC}', '\u{2122}', '\u{161}', '\u{203A}', '\u{153}', '\u{9D}', '\u{17E}', '\u{178}',
];

/// One byte of a file in Windows' usual Western characters.
fn western_character(byte: u8) -> char {
    match byte {
        0x80..=0x9F => WESTERN_80_TO_9F[usize::from(byte - 0x80)],
        _ => char::from(byte),
    }
}

/// A time such as 00:01:02,500. The hours can be left out, and a full stop can stand for the comma.
fn parse_time(text: &str) -> Option<Ticks> {
    let text = text.trim().replace(',', ".");
    let mut parts = text.rsplit(':');
    let seconds: f64 = parts.next()?.trim().parse().ok()?;
    let minutes: f64 = parts.next()?.trim().parse().ok()?;
    let hours: f64 = match parts.next() {
        Some(hours) => hours.trim().parse().ok()?,
        None => 0.0,
    };
    if parts.next().is_some() || seconds < 0.0 || minutes < 0.0 || hours < 0.0 {
        return None;
    }
    let total = hours * 3600.0 + minutes * 60.0 + seconds;
    total
        .is_finite()
        .then(|| Ticks((total * TICKS_PER_SECOND as f64).round() as i64))
}

/// The start and end from a line such as `00:00:01,000 --> 00:00:02,500 X1:40`.
fn parse_timing(line: &str) -> Option<(Ticks, Ticks)> {
    let (start, end) = line.split_once("-->")?;
    let end = end.split_whitespace().next()?;
    Some((parse_time(start)?, parse_time(end)?))
}

/// Takes out styling such as `<i>` and `{\an8}`, which BareClip has no way to show. A `<` or `{`
/// that nothing closes later on the line is a letter, as in `I <3 you`.
fn without_styling(line: &str) -> String {
    let mut kept = String::with_capacity(line.len());
    let mut closing = None;
    for (at, character) in line.char_indices() {
        match closing {
            Some(end) => {
                if character == end {
                    closing = None;
                }
            }
            None => {
                let end = match character {
                    '<' => Some('>'),
                    '{' => Some('}'),
                    _ => None,
                };
                match end {
                    Some(end) if line[at + 1..].contains(end) => closing = Some(end),
                    _ => kept.push(character),
                }
            }
        }
    }
    kept.trim().to_owned()
}

/// Whether a line is a caption's number, which is only digits.
fn is_cue_number(line: &str) -> bool {
    let line = line.trim();
    !line.is_empty() && line.chars().all(|character| character.is_ascii_digit())
}

/// Every caption in a file that has words and lasts some time, in order of when they start.
pub fn parse_srt(text: &str) -> Vec<Cue> {
    let mut cues: Vec<Cue> = Vec::new();
    let mut current: Option<(Ticks, Ticks, Vec<String>)> = None;
    let mut finish = |current: &mut Option<(Ticks, Ticks, Vec<String>)>| {
        if let Some((start, end, lines)) = current.take()
            && end > start
            && !lines.is_empty()
        {
            cues.push(Cue {
                start,
                end,
                text: lines.join("\n"),
            });
        }
    };
    let mut rows = text.lines().peekable();
    while let Some(line) = rows.next() {
        if let Some((start, end)) = parse_timing(line) {
            finish(&mut current);
            current = Some((start, end, Vec::new()));
        } else if line.trim().is_empty() {
            finish(&mut current);
        } else if is_cue_number(line)
            && rows.peek().is_some_and(|next| parse_timing(next).is_some())
        {
            // The next caption's number, in a file with no blank line before it.
        } else if let Some((_, _, lines)) = &mut current {
            let words = without_styling(line);
            if !words.is_empty() {
                lines.push(words);
            }
        }
    }
    finish(&mut current);
    cues.sort_by_key(|cue| cue.start);
    cues
}

/// A time as an SRT file writes it, such as 00:01:02,500, from a whole number of milliseconds.
fn write_time(milliseconds: i64) -> String {
    let (seconds, thousandths) = (milliseconds / 1000, milliseconds % 1000);
    let (hours, minutes, seconds) = (seconds / 3600, seconds / 60 % 60, seconds % 60);
    format!("{hours:02}:{minutes:02}:{seconds:02},{thousandths:03}")
}

/// Writes captions as an SRT file. One with no words is left out, and a blank line within one is
/// too, because a blank line is what ends a caption in the file.
pub fn write_srt(cues: &[Cue]) -> String {
    let per_thousandth = TICKS_PER_SECOND / 1000;
    let thousandths = |time: Ticks| (time.0.max(0) + per_thousandth / 2) / per_thousandth;
    let mut file = String::new();
    let mut number = 0;
    for cue in cues {
        let lines: Vec<&str> = cue
            .text
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty())
            .collect();
        if lines.is_empty() {
            continue;
        }
        number += 1;
        let start = thousandths(cue.start);
        // Anything shorter than a thousandth of a second would be dropped when read back.
        let end = thousandths(cue.end).max(start + 1);
        file.push_str(&format!(
            "{number}\r\n{} --> {}\r\n{}\r\n\r\n",
            write_time(start),
            write_time(end),
            lines.join("\r\n")
        ));
    }
    file
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cue(start: f64, end: f64, text: &str) -> Cue {
        Cue {
            start: seconds(start),
            end: seconds(end),
            text: text.to_owned(),
        }
    }

    #[test]
    fn captions_are_written_in_the_files_usual_form() {
        assert_eq!(
            write_srt(&[cue(1.0, 2.5, "Hello"), cue(3661.25, 3662.0, "Two\nlines")]),
            "1\r\n00:00:01,000 --> 00:00:02,500\r\nHello\r\n\r\n\
             2\r\n01:01:01,250 --> 01:01:02,000\r\nTwo\r\nlines\r\n\r\n"
        );
    }

    #[test]
    fn what_is_written_reads_back_the_same() {
        let cues = vec![cue(0.5, 1.25, "First"), cue(2.0, 3.75, "Second\nline")];
        assert_eq!(parse_srt(&write_srt(&cues)), cues);
    }

    #[test]
    fn a_caption_with_no_words_is_left_out_and_the_numbers_carry_on() {
        let file = write_srt(&[cue(1.0, 2.0, "  \n "), cue(3.0, 4.0, "Kept")]);
        assert!(file.starts_with("1\r\n00:00:03,000"), "{file}");
    }

    #[test]
    fn a_blank_line_inside_a_caption_doesnt_cut_it_short() {
        let cues = parse_srt(&write_srt(&[cue(1.0, 2.0, "Top\n\nBottom")]));
        assert_eq!(cues[0].text, "Top\nBottom");
    }

    #[test]
    fn a_tiny_caption_still_lasts_long_enough_to_read_back() {
        let tiny = Cue {
            start: seconds(1.0),
            end: Ticks(seconds(1.0).0 + 1),
            text: "Blink".to_owned(),
        };
        assert_eq!(parse_srt(&write_srt(&[tiny])).len(), 1);
    }

    fn seconds(value: f64) -> Ticks {
        Ticks((value * TICKS_PER_SECOND as f64).round() as i64)
    }

    #[test]
    fn a_plain_file_gives_its_captions_with_their_times() {
        let cues = parse_srt(
            "1\n00:00:01,000 --> 00:00:02,500\nHello there\n\n2\n00:01:00,250 --> 01:00:00,000\nTwo\nlines\n",
        );
        assert_eq!(
            cues,
            vec![
                Cue {
                    start: seconds(1.0),
                    end: seconds(2.5),
                    text: "Hello there".to_owned()
                },
                Cue {
                    start: seconds(60.25),
                    end: seconds(3600.0),
                    text: "Two\nlines".to_owned()
                },
            ]
        );
    }

    #[test]
    fn windows_line_endings_and_full_stops_are_understood() {
        let cues = parse_srt("1\r\n00:00:01.000 --> 00:00:02.000\r\nHello\r\n\r\n");
        assert_eq!(cues.len(), 1);
        assert_eq!(cues[0].text, "Hello");
        assert_eq!(cues[0].end, seconds(2.0));
    }

    #[test]
    fn numbers_can_be_missing_and_blank_lines_doubled() {
        let cues = parse_srt(
            "\n\n00:00:01,000 --> 00:00:02,000\nOne\n\n\n\n00:00:03,000 --> 00:00:04,000\nTwo",
        );
        assert_eq!(cues.len(), 2);
        assert_eq!(cues[1].text, "Two");
    }

    #[test]
    fn hours_can_be_left_out() {
        let cues = parse_srt("01:30.500 --> 01:32.000\nShort times\n");
        assert_eq!(cues[0].start, seconds(90.5));
    }

    #[test]
    fn position_notes_after_a_time_are_ignored() {
        let cues = parse_srt("00:00:01,000 --> 00:00:02,000 X1:40 X2:600 Y1:20 Y2:50\nHi\n");
        assert_eq!(cues[0].end, seconds(2.0));
    }

    #[test]
    fn styling_is_taken_out_and_words_are_kept() {
        let cues = parse_srt(
            "00:00:01,000 --> 00:00:02,000\n{\\an8}<i>Slanted</i> and <font color=\"red\">red</font>\n",
        );
        assert_eq!(cues[0].text, "Slanted and red");
    }

    #[test]
    fn a_caption_with_no_words_or_no_length_is_passed_over() {
        let cues = parse_srt(
            "00:00:01,000 --> 00:00:02,000\n<i></i>\n\n00:00:05,000 --> 00:00:05,000\nNo length\n\n00:00:09,000 --> 00:00:08,000\nBackwards\n\n00:00:10,000 --> 00:00:11,000\nKept\n",
        );
        assert_eq!(cues.len(), 1);
        assert_eq!(cues[0].text, "Kept");
    }

    #[test]
    fn a_broken_block_doesnt_lose_the_ones_around_it() {
        let cues = parse_srt(
            "1\n00:00:01,000 --> 00:00:02,000\nOne\n\n2\nnot a time --> at all\nLost\n\n3\n00:00:03,000 --> 00:00:04,000\nThree\n",
        );
        assert_eq!(cues.len(), 2);
        assert_eq!(cues[1].text, "Three");
    }

    #[test]
    fn captions_come_out_in_order_of_time() {
        let cues = parse_srt(
            "00:00:05,000 --> 00:00:06,000\nLater\n\n00:00:01,000 --> 00:00:02,000\nFirst\n",
        );
        assert_eq!(cues[0].text, "First");
    }

    #[test]
    fn something_that_isnt_subtitles_gives_nothing() {
        assert!(parse_srt("").is_empty());
        assert!(parse_srt("Just some notes\nabout nothing\n").is_empty());
    }

    #[test]
    fn every_way_a_file_can_be_written_comes_out_as_the_same_words() {
        let words = "Caf\u{e9}";
        assert_eq!(decode_subtitles(words.as_bytes()), words);
        let with_mark = [&[0xEF, 0xBB, 0xBF], words.as_bytes()].concat();
        assert_eq!(decode_subtitles(&with_mark), words);
        let little: Vec<u8> = [0xFF, 0xFE]
            .into_iter()
            .chain(words.encode_utf16().flat_map(u16::to_le_bytes))
            .collect();
        assert_eq!(decode_subtitles(&little), words);
        let big: Vec<u8> = [0xFE, 0xFF]
            .into_iter()
            .chain(words.encode_utf16().flat_map(u16::to_be_bytes))
            .collect();
        assert_eq!(decode_subtitles(&big), words);
        assert_eq!(decode_subtitles(b"Caf\xE9"), words, "an older Western file");
    }

    #[test]
    fn an_older_western_file_keeps_its_quotes_dashes_and_euro_sign() {
        assert_eq!(
            decode_subtitles(b"\x93hi\x94 \x91yes\x92 \x96 \x97 \x85 \x80 \x99"),
            "\u{201C}hi\u{201D} \u{2018}yes\u{2019} \u{2013} \u{2014} \u{2026} \u{20AC} \u{2122}"
        );
    }

    #[test]
    fn the_places_windows_leaves_empty_keep_their_own_value() {
        assert_eq!(
            decode_subtitles(b"\x81\x8D\x8F\x90\x9D\xFF"),
            "\u{81}\u{8D}\u{8F}\u{90}\u{9D}\u{FF}"
        );
    }

    #[test]
    fn a_bracket_nothing_closes_is_kept_as_a_letter() {
        let cues = parse_srt(
            "00:00:01,000 --> 00:00:02,000\nI <3 you\n5 < 10 { not styling\n<i>kept</i> {\\an8}words\n",
        );
        assert_eq!(cues[0].text, "I <3 you\n5 < 10 { not styling\nkept words");
    }

    #[test]
    fn a_number_straight_before_a_time_starts_the_next_caption() {
        let cues = parse_srt(
            "1\n00:00:01,000 --> 00:00:02,000\nHello\n2\n00:00:03,000 --> 00:00:04,000\nWorld\n",
        );
        let words: Vec<&str> = cues.iter().map(|cue| cue.text.as_str()).collect();
        assert_eq!(words, ["Hello", "World"]);
    }

    #[test]
    fn a_caption_that_is_only_a_number_is_kept() {
        let cues =
            parse_srt("00:00:01,000 --> 00:00:02,000\n42\n\n00:00:03,000 --> 00:00:04,000\nNext\n");
        assert_eq!(cues[0].text, "42");
    }
}
