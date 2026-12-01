#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::io::BufReader;

use super::{Dialect, FrameError, Limits, Record, Records};

/// The dialect of the synthetic files below: records named by `KIND`, with multi-line `TEXT`.
fn dialect() -> Dialect {
    Dialect::new().with_kind_property("KIND").with_multi_line_property("TEXT")
}

/// Frames `text` with the default limits, collecting records until the first error.
fn frame(text: &[u8]) -> (Vec<Record>, Option<FrameError>) {
    frame_with(text, Limits::default())
}

/// Frames `text` with the given limits, collecting records until the first error.
fn frame_with(text: &[u8], limits: Limits) -> (Vec<Record>, Option<FrameError>) {
    let mut records = Vec::new();
    for item in Records::new(text, dialect(), limits) {
        match item {
            Ok(record) => records.push(record),
            Err(error) => return (records, Some(error)),
        }
    }
    (records, None)
}

/// The names and values of a record's properties, as text, for compact assertions.
fn pairs(record: &Record) -> Vec<(String, String)> {
    record
        .properties()
        .iter()
        .map(|property| (String::from_utf8_lossy(property.name()).into_owned(), String::from_utf8_lossy(property.value()).into_owned()))
        .collect()
}

/// Owned copies of name and value pairs, to compare with [`pairs`].
fn owned(pairs: &[(&str, &str)]) -> Vec<(String, String)> {
    pairs.iter().map(|(name, value)| ((*name).to_owned(), (*value).to_owned())).collect()
}

const THREE_RECORDS: &[u8] = b"|KIND=Board|VERSION=5.01\r\n\
|KIND=Track|LAYER=TOP|X1=1000mil|WIDTH=10mil\r\n\
|KIND=Text|TEXT=R1|HEIGHT=40mil\r\n";

/// Three records split into three records with their properties.
#[test]
fn three_records_split_into_three_records_with_their_properties() {
    let (records, error) = frame(THREE_RECORDS);
    assert!(error.is_none(), "{error:?}");
    assert_eq!(records.len(), 3);
    assert_eq!(pairs(&records[0]), owned(&[("KIND", "Board"), ("VERSION", "5.01")]));
    assert_eq!(pairs(&records[1]), owned(&[("KIND", "Track"), ("LAYER", "TOP"), ("X1", "1000mil"), ("WIDTH", "10mil"),]));
    assert_eq!(pairs(&records[2]), owned(&[("KIND", "Text"), ("TEXT", "R1"), ("HEIGHT", "40mil")]));
    let starts: Vec<_> = records.iter().map(|record| (record.offset(), record.line())).collect();
    assert_eq!(starts, vec![(0, 1), (26, 2), (72, 3)]);
    assert_eq!(records[1].kind(), Some(&b"Track"[..]));
    assert_eq!(records[1].value("width"), Some(&b"10mil"[..]));
    assert_eq!(records[1].properties()[2].offset(), 48);
}

/// The layout of 43 of the 57 schematic saves we inspected: a header line without a record kind,
/// then one record per line, each starting with `|`. The other 14 also hold continued records.
#[test]
fn a_header_line_then_one_record_per_line_frames_line_by_line() {
    let text = b"|HEADER=Synthetic sheet|COUNT=3\r\n\
|KIND=Part|NAME=R1\r\n\
|KIND=Pin|OWNER=0|NAME=1\r\n\
|KIND=Note|LABEL=three words here\r\n";
    let (records, error) = frame(text);
    assert!(error.is_none(), "{error:?}");
    let kinds: Vec<_> = records.iter().map(Record::kind).collect();
    assert_eq!(kinds, vec![None, Some(&b"Part"[..]), Some(&b"Pin"[..]), Some(&b"Note"[..])]);
    assert_eq!(pairs(&records[0]), owned(&[("HEADER", "Synthetic sheet"), ("COUNT", "3")]));
    let starts: Vec<_> = records.iter().map(|record| (record.offset(), record.line())).collect();
    assert_eq!(starts, vec![(0, 1), (33, 2), (53, 3), (79, 4)]);
    assert_eq!(records[3].value("LABEL"), Some(&b"three words here"[..]));
}

/// Verbatim 1-based lines 1-5 (997 bytes, CR LF) of
/// `samples/Altium Designer/Sample Schematic Sheet.SchDoc` from `github-linguist/linguist`
/// at commit `4e8c36402612d0a9bb83f42fdd5da2c9764fad06`:
/// <https://github.com/github-linguist/linguist/blob/4e8c36402612d0a9bb83f42fdd5da2c9764fad06/samples/Altium%20Designer/Sample%20Schematic%20Sheet.SchDoc>
///
/// Authored by Jeremy Blum (`@sciguy14`, PR `#4538`) in Altium Designer 19.
/// Licensed under the MIT License (`Copyright (c) 2017 GitHub, Inc.`); see `ATTRIBUTION.md`
/// for the full MIT notice. Only lines 1-5 are included; nothing else from that file is used.
const LINGUIST_AD19_SCHEMATIC_EXCERPT: &[u8] = b"\
|HEADER=Protel for Windows - Schematic Capture Ascii File Version 5.0|WEIGHT=120|MINORVERSION=2|UNIQUEID=VUNWLVBI\r\n\
|RECORD=31|FONTIDCOUNT=4|SIZE1=10|FONTNAME1=Times New Roman|SIZE2=12|FONTNAME2=Times New Roman\
|SIZE3=10|ITALIC3=T|FONTNAME3=Times New Roman|SIZE4=15|ITALIC4=T|BOLD4=T|FONTNAME4=Times New Roman\
|USEMBCS=T|ISBOC=T|HOTSPOTGRIDON=T|HOTSPOTGRIDSIZE=4|SHEETSTYLE=10|SYSTEMFONT=1|BORDERON=T\
|SHEETNUMBERSPACESIZE=12|AREACOLOR=16317695|SNAPGRIDON=T|SNAPGRIDSIZE=10|VISIBLEGRIDON=T\
|VISIBLEGRIDSIZE=10|CUSTOMX=1000|CUSTOMY=800|SHOWTEMPLATEGRAPHICS=T\
|TEMPLATEFILENAME=C:\\Users\\Public\\Documents\\Altium\\AD19\\Templates\\Letter.SchDot|DISPLAY_UNIT=0\r\n\
|RECORD=39|ISNOTACCESIBLE=T|OWNERPARTID=-1|FILENAME=C:\\Users\\Public\\Documents\\Altium\\AD19\\Templates\\Letter.SchDot\r\n\
|RECORD=4|OWNERINDEX=1|OWNERPARTID=-1|LOCATION.X=806|LOCATION.Y=30|COLOR=8388608|FONTID=1|TEXT==sheetnumber\r\n\
|RECORD=4|OWNERINDEX=1|INDEXINSHEET=1|OWNERPARTID=-1|LOCATION.X=875|LOCATION.Y=70|COLOR=8388608|FONTID=3|TEXT==organization\r\n";

/// Checks the header and the first four record boundaries on the 5-line MIT-licensed
/// `Advanced Schematic ascii` excerpt from `github-linguist/linguist`
/// (`4e8c36402612d0a9bb83f42fdd5da2c9764fad06`, `samples/Altium Designer/Sample Schematic Sheet.SchDoc`,
/// lines 1-5, authored by Jeremy Blum `@sciguy14`, PR `#4538`, `Copyright (c) 2017 GitHub, Inc.`).
#[test]
fn real_advanced_schematic_ascii_excerpt_frames_header_and_record_boundaries() {
    assert_eq!(LINGUIST_AD19_SCHEMATIC_EXCERPT.len(), 997);
    let schematic_dialect = Dialect::new().with_kind_property("RECORD").with_multi_line_property("TEXT");
    let mut records = Vec::new();
    let mut error = None;
    for item in Records::new(LINGUIST_AD19_SCHEMATIC_EXCERPT, schematic_dialect, Limits::default()) {
        match item {
            Ok(record) => records.push(record),
            Err(err) => {
                error = Some(err);
                break;
            }
        }
    }
    assert!(error.is_none(), "{error:?}");
    let summary: Vec<_> = records.iter().map(|record| (record.offset(), record.line(), record.kind(), record.properties().len())).collect();
    assert_eq!(
        summary,
        vec![
            (0, 1, None, 4),
            (115, 2, Some(&b"31"[..]), 31),
            (648, 3, Some(&b"39"[..]), 4),
            (763, 4, Some(&b"4"[..]), 8),
            (872, 5, Some(&b"4"[..]), 9),
        ]
    );
    assert_eq!(records[0].value("HEADER"), Some(&b"Protel for Windows - Schematic Capture Ascii File Version 5.0"[..]));
    assert_eq!(records[0].value("WEIGHT"), Some(&b"120"[..]));
    assert_eq!(records[0].value("MINORVERSION"), Some(&b"2"[..]));
    assert_eq!(records[0].value("UNIQUEID"), Some(&b"VUNWLVBI"[..]));
    assert_eq!(records[1].value("FONTIDCOUNT"), Some(&b"4"[..]));
    assert_eq!(records[1].value("FONTNAME1"), Some(&b"Times New Roman"[..]));
    assert_eq!(records[1].value("TEMPLATEFILENAME"), Some(&br"C:\Users\Public\Documents\Altium\AD19\Templates\Letter.SchDot"[..]));
    assert_eq!(records[1].value("DISPLAY_UNIT"), Some(&b"0"[..]));
    assert_eq!(records[2].value("ISNOTACCESIBLE"), Some(&b"T"[..]));
    assert_eq!(records[2].value("OWNERPARTID"), Some(&b"-1"[..]));
    assert_eq!(records[2].value("FILENAME"), Some(&br"C:\Users\Public\Documents\Altium\AD19\Templates\Letter.SchDot"[..]));
    assert_eq!(records[3].value("OWNERINDEX"), Some(&b"1"[..]));
    assert_eq!(records[3].value("TEXT"), Some(&b"=sheetnumber"[..]));
    assert_eq!(records[4].value("OWNERINDEX"), Some(&b"1"[..]));
    assert_eq!(records[4].value("INDEXINSHEET"), Some(&b"1"[..]));
    assert_eq!(records[4].value("TEXT"), Some(&b"=organization"[..]));
}

/// A record continued on a line that holds `|` but no `NAME=VALUE` property is not framed yet:
/// the reader yields the complete preceding record and the first physical line (initial fragment)
/// of the continued record, then stops with `PropertyWithoutValue` on the continuation line.
#[test]
fn a_continuation_line_without_a_property_stops_framing_at_that_line() {
    let (records, error) = frame(b"|KIND=Part|NAME=R1\r\n|KIND=Data|SIZE=4|DATA=ab\r\ncdef|g\r\n");
    assert_eq!(records.len(), 2);
    assert_eq!((records[0].offset(), records[0].line()), (0, 1));
    assert_eq!(pairs(&records[0]), owned(&[("KIND", "Part"), ("NAME", "R1")]));
    assert_eq!((records[1].offset(), records[1].line()), (20, 2));
    assert_eq!(pairs(&records[1]), owned(&[("KIND", "Data"), ("SIZE", "4"), ("DATA", "ab")]));
    match error {
        Some(FrameError::PropertyWithoutValue { offset, line }) => assert_eq!((offset, line), (47, 3)),
        other => panic!("expected a property without value, got {other:?}"),
    }
}

/// A truncated record is reported with its offset and line.
#[test]
fn a_truncated_record_is_reported_with_its_offset_and_line() {
    let cut = &THREE_RECORDS[..THREE_RECORDS.len() - 8];
    let (records, error) = frame(cut);
    assert_eq!(records.len(), 2, "the complete records come first");
    match error {
        Some(FrameError::Truncated { record_offset, record_line, end_offset }) => {
            assert_eq!((record_offset, record_line), (72, 3));
            assert_eq!(end_offset, cut.len() as u64);
        }
        other => panic!("expected a truncated record, got {other:?}"),
    }
}

/// A file cut inside a multi line text names the record it cut.
#[test]
fn a_file_cut_inside_a_multi_line_text_names_the_record_it_cut() {
    let (records, error) = frame(b"|KIND=Pad|X=1mil\r\n|KIND=Text|TEXT=first\r\nsecond");
    assert_eq!(records.len(), 1);
    match error {
        Some(FrameError::Truncated { record_offset, record_line, .. }) => assert_eq!((record_offset, record_line), (18, 2)),
        other => panic!("expected a truncated record, got {other:?}"),
    }
}

/// A text value keeps its raw line breaks and later properties.
#[test]
fn a_text_value_keeps_its_raw_line_breaks_and_later_properties() {
    let text = b"|KIND=Text|TEXT=Fabrication notes\r\n1. Copper 35 um\r\n\r\n3. Finish ENIG|HEIGHT=40mil|ROTATION=0\r\n\
|KIND=Track|WIDTH=10mil\r\n";
    let (records, error) = frame(text);
    assert!(error.is_none(), "{error:?}");
    assert_eq!(records.len(), 2);
    assert_eq!(records[0].value("TEXT"), Some(&b"Fabrication notes\r\n1. Copper 35 um\r\n\r\n3. Finish ENIG"[..]));
    assert_eq!(records[0].value("HEIGHT"), Some(&b"40mil"[..]));
    assert_eq!(records[0].value("ROTATION"), Some(&b"0"[..]));
    let height = records[0].property("HEIGHT").unwrap();
    assert_eq!(height.line(), 4);
    assert_eq!(records[1].line(), 5);
    assert_eq!(records[1].kind(), Some(&b"Track"[..]));
}

/// Records that start a line without a leading bar are framed.
#[test]
fn records_that_start_a_line_without_a_leading_bar_are_framed() {
    let text = b"KIND=Board|VERSION=5.01\r\n\
|KIND=Text|TEXT=one line\r\n\
KIND=Track|WIDTH=10mil\r\n\
KIND=Pad|X=1mil\r\n";
    let (records, error) = frame(text);
    assert!(error.is_none(), "{error:?}");
    let kinds: Vec<_> = records.iter().map(Record::kind).collect();
    assert_eq!(kinds, vec![Some(&b"Board"[..]), Some(&b"Text"[..]), Some(&b"Track"[..]), Some(&b"Pad"[..]),]);
    assert_eq!(records[1].value("TEXT"), Some(&b"one line"[..]));
    assert_eq!(records[2].offset(), 51);
}

/// A line that does not continue an open text starts its own record.
#[test]
fn a_line_that_does_not_continue_an_open_text_starts_its_own_record() {
    let (records, error) = frame(b"|KIND=Pad|X=1mil\r\n|X=2mil|Y=3mil\r\n");
    assert!(error.is_none(), "{error:?}");
    assert_eq!(records.len(), 2);
    assert_eq!(records[1].kind(), None);
    assert_eq!(pairs(&records[1]), owned(&[("X", "2mil"), ("Y", "3mil")]));
}

/// Records sharing one line are split at the second kind.
#[test]
fn records_sharing_one_line_are_split_at_the_second_kind() {
    let (records, error) = frame(b"|KIND=Track|WIDTH=10mil|KIND=Pad|X=1mil\r\n");
    assert!(error.is_none(), "{error:?}");
    assert_eq!(records.len(), 2);
    assert_eq!(pairs(&records[0]), owned(&[("KIND", "Track"), ("WIDTH", "10mil")]));
    assert_eq!(pairs(&records[1]), owned(&[("KIND", "Pad"), ("X", "1mil")]));
    assert_eq!(records[1].offset(), 24);
}

/// LF line breaks and blank lines between records are accepted.
#[test]
fn lf_line_breaks_and_blank_lines_between_records_are_accepted() {
    let (records, error) = frame(b"|KIND=Pad|X=1mil\n\n|KIND=Text|TEXT=a\nb|H=1mil\n");
    assert!(error.is_none(), "{error:?}");
    assert_eq!(records.len(), 2);
    assert_eq!(records[1].value("TEXT"), Some(&b"a\nb"[..]));
    assert_eq!(records[1].line(), 3);
}

/// A property without equals is reported at its offset.
#[test]
fn a_property_without_equals_is_reported_at_its_offset() {
    let (records, error) = frame(b"|KIND=Pad|X=1mil\r\n|KIND=Track|WIDTH\r\n");
    assert_eq!(records.len(), 1);
    match error {
        Some(FrameError::PropertyWithoutValue { offset, line }) => {
            assert_eq!((offset, line), (30, 2));
        }
        other => panic!("expected a property without value, got {other:?}"),
    }
}

/// A property with an empty name is refused.
#[test]
fn a_property_with_an_empty_name_is_refused() {
    let (_, error) = frame(b"|KIND=Pad|=1mil\r\n");
    assert!(matches!(error, Some(FrameError::EmptyPropertyName { offset: 10, line: 1 })), "{error:?}");
}

/// Framing stops after the first error.
#[test]
fn framing_stops_after_the_first_error() {
    let mut records = Records::new(&b"|KIND=Pad|BROKEN\r\n|KIND=Pad|X=1mil\r\n"[..], dialect(), Limits::default());
    assert!(matches!(records.next(), Some(Err(FrameError::PropertyWithoutValue { .. }))));
    assert!(records.next().is_none());
    assert!(records.next().is_none());
}

/// Record size limit accepts the limit and refuses one byte more.
#[test]
fn record_size_limit_accepts_the_limit_and_refuses_one_byte_more() {
    let line = b"|KIND=Pad|X=1mil\r\n";
    let content = line.len() - 2;
    let at_limit = Limits { max_record_bytes: content, ..Limits::default() };
    let (records, error) = frame_with(line, at_limit);
    assert!(error.is_none(), "{error:?}");
    assert_eq!(records.len(), 1);

    let below = Limits { max_record_bytes: content - 1, ..Limits::default() };
    let (records, error) = frame_with(line, below);
    assert!(records.is_empty());
    assert!(matches!(error, Some(FrameError::RecordTooLarge { record_offset: 0, record_line: 1, .. })), "{error:?}");
}

/// Record size limit counts every line of a multi line text.
#[test]
fn record_size_limit_counts_every_line_of_a_multi_line_text() {
    let text = b"|KIND=Text|TEXT=aaaa\r\nbbbb\r\n";
    // 20 bytes on the first line, then a CR LF and 4 more bytes in the value.
    let at_limit = Limits { max_record_bytes: 26, ..Limits::default() };
    let (records, error) = frame_with(text, at_limit);
    assert!(error.is_none(), "{error:?}");
    assert_eq!(records[0].value("TEXT"), Some(&b"aaaa\r\nbbbb"[..]));

    let below = Limits { max_record_bytes: 25, ..Limits::default() };
    let (_, error) = frame_with(text, below);
    assert!(matches!(error, Some(FrameError::RecordTooLarge { record_offset: 0, .. })), "{error:?}");
}

#[test]
fn same_line_records_get_separate_byte_and_property_budgets() {
    let limits = Limits { max_record_bytes: 8, max_properties: 1, ..Limits::default() };
    let text = b"|KIND=A|kind=B|KiNd=C\r\n";
    // Force both the kind prefix and CR LF across buffer boundaries.
    let records: Vec<_> = Records::new(BufReader::with_capacity(1, &text[..]), dialect(), limits).collect::<Result<_, _>>().unwrap();
    let starts: Vec<_> = records.iter().map(|record| (record.offset(), record.line(), record.kind())).collect();
    assert_eq!(starts, [(0, 1, Some(&b"A"[..])), (8, 1, Some(&b"B"[..])), (15, 1, Some(&b"C"[..]))]);

    let below = Limits { max_record_bytes: 7, ..limits };
    let (records, error) = frame_with(text, below);
    assert!(records.is_empty());
    assert!(matches!(error, Some(FrameError::RecordTooLarge { record_offset: 0, record_line: 1, limit: 7 })));
}

#[test]
fn multiline_budget_stops_at_the_next_same_line_kind() {
    // First record: 14 bytes + 2-byte internal break + `y|` = 18 bytes.
    let text = b"|KIND=A|TEXT=x\r\ny|KIND=B\r\n";
    let limits = Limits { max_record_bytes: 18, ..Limits::default() };
    let (records, error) = frame_with(text, limits);
    assert!(error.is_none(), "{error:?}");
    assert_eq!(records.len(), 2);
    assert_eq!(records[0].value("TEXT"), Some(&b"x\r\ny"[..]));
    assert_eq!((records[1].offset(), records[1].line()), (18, 2));
    assert_eq!(records[1].kind(), Some(&b"B"[..]));

    let (records, error) = frame_with(text, Limits { max_record_bytes: 17, ..limits });
    assert!(records.is_empty());
    assert!(matches!(error, Some(FrameError::RecordTooLarge { record_offset: 0, record_line: 1, limit: 17 })));
}

#[test]
fn complete_record_precedes_oversized_record_on_the_next_line() {
    // A kind prefix on the next line closes the open text, regardless of that line's length.
    let limits = Limits { max_record_bytes: 14, ..Limits::default() };
    for text in [&b"|KIND=A|TEXT=x\n|KIND=abcdefghijklmnop\n"[..], &b"|KIND=A|TEXT=x\nkind=abcdefghijklmnop\n"[..]] {
        let (records, error) = frame_with(text, limits);
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].value("TEXT"), Some(&b"x"[..]));
        assert!(matches!(error, Some(FrameError::RecordTooLarge { record_offset: 15, record_line: 2, limit: 14 })));
    }
}

#[test]
fn oversized_continuation_names_the_open_record_start() {
    let (records, error) = frame_with(b"|KIND=P\n|KIND=A|TEXT=x\nabcdefghijklmnopq\n", Limits { max_record_bytes: 15, ..Limits::default() });
    assert_eq!(records.len(), 1);
    assert_eq!(records[0].kind(), Some(&b"P"[..]));
    assert!(matches!(error, Some(FrameError::RecordTooLarge { record_offset: 8, record_line: 2, limit: 15 })));
}

#[test]
fn same_line_boundary_yields_before_reading_the_later_value() {
    let text = b"|KIND=A|KIND=oversized|KIND=C\r\n";
    let limits = Limits { max_record_bytes: 8, ..Limits::default() };
    let mut records = Records::new(&text[..], dialect(), limits);
    assert_eq!(records.next().unwrap().unwrap().kind(), Some(&b"A"[..]));
    assert_eq!(records.input.reader, b"oversized|KIND=C\r\n");
    assert!(matches!(records.next(), Some(Err(FrameError::RecordTooLarge { record_offset: 8, record_line: 1, limit: 8 }))));
    assert!(records.next().is_none());
}

#[test]
fn same_line_truncation_does_not_hide_a_complete_record() {
    let text = b"|KIND=A|KIND=B";
    let (records, error) = frame(text);
    assert_eq!(records.len(), 1);
    assert_eq!(records[0].kind(), Some(&b"A"[..]));
    assert!(matches!(error, Some(FrameError::Truncated { record_offset: 8, record_line: 1, end_offset: 14 })));
}

#[test]
fn excess_property_value_is_not_read() {
    let limits = Limits { max_properties: 1, ..Limits::default() };
    let mut records = Records::new(&b"|KIND=A|X=unread\n"[..], dialect(), limits);
    assert!(matches!(records.next(), Some(Err(FrameError::TooManyProperties { record_offset: 0, record_line: 1, limit: 1 }))));
    assert_eq!(records.input.reader, b"=unread\n");
    assert!(records.next().is_none());
}

/// Property count limit accepts the limit and refuses one more.
#[test]
fn property_count_limit_accepts_the_limit_and_refuses_one_more() {
    let line = b"|KIND=Pad|X=1mil|Y=2mil\r\n";
    let at_limit = Limits { max_properties: 3, ..Limits::default() };
    let (records, error) = frame_with(line, at_limit);
    assert!(error.is_none(), "{error:?}");
    assert_eq!(records[0].properties().len(), 3);

    let below = Limits { max_properties: 2, ..Limits::default() };
    let (_, error) = frame_with(line, below);
    assert!(matches!(error, Some(FrameError::TooManyProperties { limit: 2, .. })), "{error:?}");
}

/// Property name limit accepts the limit and refuses one byte more.
#[test]
fn property_name_limit_accepts_the_limit_and_refuses_one_byte_more() {
    let line = b"|KIND=Pad|WIDTH=10mil\r\n";
    let at_limit = Limits { max_name_bytes: 5, ..Limits::default() };
    let (records, error) = frame_with(line, at_limit);
    assert!(error.is_none(), "{error:?}");
    assert_eq!(records.len(), 1);

    let below = Limits { max_name_bytes: 4, ..Limits::default() };
    let (_, error) = frame_with(line, below);
    assert!(matches!(error, Some(FrameError::PropertyNameTooLong { offset: 10, line: 1, limit: 4 })), "{error:?}");
}

/// Error messages name the offset and line.
#[test]
fn error_messages_name_the_offset_and_line() {
    let error = FrameError::Truncated { record_offset: 72, record_line: 3, end_offset: 90 };
    assert_eq!(error.to_string(), "the file ends at byte 90 inside the record that starts at byte 72 (line 3)");
}
