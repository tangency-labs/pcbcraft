#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use super::{
    Angle, FineLength, Length, ValueError, ValueProblem, decode_angle, decode_char_codes, decode_fine_length, decode_integer, decode_length,
};
use crate::framing::{Dialect, Limits, Record, Records};

/// Frames a synthetic file whose records are named by `KIND`, expecting no framing error.
fn records(text: &[u8]) -> Vec<Record> {
    let dialect = Dialect::new().with_kind_property("KIND").with_multi_line_property("TEXT");
    Records::new(text, dialect, Limits::default()).collect::<Result<_, _>>().unwrap()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PasteMode {
    Rule,
    Manual,
    None,
}

const PASTE_MODES: &[(&str, PasteMode)] = &[("Rule", PasteMode::Rule), ("Manual", PasteMode::Manual), ("None", PasteMode::None)];

/// Each encoding decodes to its exact value.
#[test]
fn each_encoding_decodes_to_its_exact_value() {
    let text = b"|KIND=Pad|X=5940.942mil|Y=1000mil|SIZE=100mil|PASTEEXPANSION=-25mil\
|ROTATION=2.70000000000000E+0002|PLATED=TRUE|LOCKED=false|PASTEMODE=manual|COUNT=72\
|TEXT=Line one\r\nLine two|CHARS=65,81,48,51,84,84\r\n\
|KIND=Region|V0X=37548426.765643|GRID=196850.393701\r\n";
    let records = records(text);
    let pad = &records[0];

    assert_eq!(pad.length("SIZE").unwrap(), Some(Length::from_internal_units(1_000_000)));
    assert_eq!(pad.length("SIZE").unwrap().map(Length::to_nm), Some(2_540_000));
    assert_eq!(pad.length("Y").unwrap().map(Length::to_nm), Some(25_400_000));
    assert_eq!(pad.length("PASTEEXPANSION").unwrap().map(Length::to_nm), Some(-635_000));
    let x = pad.length("X").unwrap().unwrap();
    assert_eq!(x.internal_units(), 59_409_420);
    // 59,409,420 units of 2.54 nm are 150,899,926.8 nm.
    assert_eq!(x.to_nm(), 150_899_927);

    assert_eq!(pad.angle("ROTATION").unwrap(), Some(Angle::from_microdegrees(270_000_000)));
    assert_eq!(pad.flag("PLATED").unwrap(), Some(true));
    assert_eq!(pad.flag("LOCKED").unwrap(), Some(false));
    assert_eq!(pad.word("PASTEMODE", PASTE_MODES).unwrap(), Some(PasteMode::Manual));
    assert_eq!(pad.integer("COUNT").unwrap(), Some(72));
    assert_eq!(pad.text("TEXT").unwrap().as_deref(), Some("Line one\r\nLine two"));
    assert_eq!(pad.char_codes("CHARS").unwrap().as_deref(), Some("AQ03TT"));
    assert_eq!(pad.length("ABSENT").unwrap(), None);

    let region = &records[1];
    let vertex = region.fine_length("V0X").unwrap().unwrap();
    assert_eq!(vertex, FineLength::from_micro_units(37_548_426_765_643));
    // 37,548,426.765643 units of 2.54 nm are 95,373,003.98 nm.
    assert_eq!(vertex.to_nm(), 95_373_004);
    // A 0.5 mm grid, written in internal units.
    assert_eq!(region.fine_length("GRID").unwrap().map(FineLength::to_nm), Some(500_000));
}

/// An out of range value names its record and property.
#[test]
fn an_out_of_range_value_names_its_record_and_property() {
    let records = records(b"|KIND=Board|VERSION=5.01\r\n|KIND=Track|WIDTH=10mil|X1=39370078.7402mil\r\n");
    let error = records[1].length("X1").unwrap_err();
    assert_eq!(
        error,
        ValueError {
            record_kind: Some("Track".into()),
            record_offset: 26,
            record_line: 2,
            property: "X1".into(),
            value: "39370078.7402mil".into(),
            problem: ValueProblem::OutOfRange { range: "at most 1 km either side of zero" },
        }
    );
    assert_eq!(
        error.to_string(),
        "property X1 of the Track record at byte 26 (line 2) has the value '39370078.7402mil': \
         out of range: at most 1 km either side of zero"
    );
}

/// A malformed value names its record and property.
#[test]
fn a_malformed_value_names_its_record_and_property() {
    let records = records(b"|KIND=Track|WIDTH=10mm\r\n");
    let error = records[0].length("WIDTH").unwrap_err();
    assert_eq!(error.record_kind.as_deref(), Some("Track"));
    assert_eq!(error.property, "WIDTH");
    assert_eq!(error.value, "10mm");
    assert_eq!(error.problem, ValueProblem::Malformed { expected: "a length in mil, such as 10.5mil" });
}

/// Length range accepts the last unit and refuses the next.
#[test]
fn length_range_accepts_the_last_unit_and_refuses_the_next() {
    // 393,700,787,401 units are 999,999,999,998.54 nm, inside the shared 1 km limit.
    assert_eq!(decode_length(b"39370078.7401mil"), Ok(Length::from_internal_units(393_700_787_401)));
    assert_eq!(decode_length(b"-39370078.7401mil"), Ok(Length::from_internal_units(-393_700_787_401)));
    assert!(matches!(decode_length(b"39370078.7402mil"), Err(ValueProblem::OutOfRange { .. })));
    assert!(matches!(decode_length(b"-39370078.7402mil"), Err(ValueProblem::OutOfRange { .. })));
}

/// Scaling large but syntactically valid mantissas returns a typed range error, not a panic.
#[test]
fn length_scaling_overflow_is_a_range_error() {
    let range = Err(ValueProblem::OutOfRange { range: "at most 1 km either side of zero" });
    for length in [&b"999999999999999999999999999999999999mil"[..], b"-999999999999999999999999999999999999mil"] {
        assert_eq!(decode_length(length), range);
    }
    for length in [&b"999999999999999999999999999999999999"[..], b"-999999999999999999999999999999999999"] {
        assert!(matches!(decode_fine_length(length), Err(ValueProblem::OutOfRange { range: "at most 1 km either side of zero" })));
    }
}

/// Length precision accepts four decimals and refuses a fifth.
#[test]
fn length_precision_accepts_four_decimals_and_refuses_a_fifth() {
    assert_eq!(decode_length(b"2283.4675mil"), Ok(Length::from_internal_units(22_834_675)));
    assert_eq!(decode_length(b"2283.467500mil"), Ok(Length::from_internal_units(22_834_675)));
    assert_eq!(decode_length(b"2283.46751mil"), Err(ValueProblem::TooPrecise { max_decimals: 4 }));
}

/// Malformed lengths are refused.
#[test]
fn malformed_lengths_are_refused() {
    for value in [&b""[..], b"mil", b"-mil", b".mil", b"1.2.3mil", b"1e3mil", b"--1mil", b" 1mil", b"1 mil", b"12", b"0x10mil"] {
        assert!(matches!(decode_length(value), Err(ValueProblem::Malformed { .. })), "{:?}", String::from_utf8_lossy(value));
    }
    assert_eq!(decode_length(b"1MIL"), Ok(Length::from_internal_units(10_000)));
    assert_eq!(decode_length(b".5mil"), Ok(Length::from_internal_units(5_000)));
    assert_eq!(decode_length(b"+5.mil"), Ok(Length::from_internal_units(50_000)));
}

/// Fine lengths keep six decimals and refuse a seventh.
#[test]
fn fine_lengths_keep_six_decimals_and_refuse_a_seventh() {
    assert_eq!(decode_fine_length(b"83992890.000000"), Ok(FineLength::from_micro_units(83_992_890_000_000)));
    assert_eq!(decode_fine_length(b"0.0000001"), Err(ValueProblem::TooPrecise { max_decimals: 6 }));
    // Floor the exact engine bound at the precision of the fine unit, not whole units.
    assert_eq!(decode_fine_length(b"393700787401.574803"), Ok(FineLength::from_micro_units(393_700_787_401_574_803)));
    assert_eq!(decode_fine_length(b"-393700787401.574803"), Ok(FineLength::from_micro_units(-393_700_787_401_574_803)));
    assert!(matches!(decode_fine_length(b"393700787401.574804"), Err(ValueProblem::OutOfRange { .. })));
    assert!(matches!(decode_fine_length(b"-393700787401.574804"), Err(ValueProblem::OutOfRange { .. })));
}

/// Angles decode with and without an exponent.
#[test]
fn angles_decode_with_and_without_an_exponent() {
    assert_eq!(decode_angle(b"0.00000000000000E+0000"), Ok(Angle::from_microdegrees(0)));
    assert_eq!(decode_angle(b"9.0E+0001"), Ok(Angle::from_microdegrees(90_000_000)));
    assert_eq!(decode_angle(b"-4.5e1"), Ok(Angle::from_microdegrees(-45_000_000)));
    assert_eq!(decode_angle(b"12.25"), Ok(Angle::from_microdegrees(12_250_000)));
    // One third of a degree rounds once to the nearest microdegree.
    assert_eq!(decode_angle(b"3.33333333333333E-0001"), Ok(Angle::from_microdegrees(333_333)));
    assert_eq!(decode_angle(b"1.0E-0064"), Ok(Angle::from_microdegrees(0)));
    for zero in [&b"0E+64"[..], b"-0E+64", b"+0.0E-64"] {
        assert_eq!(decode_angle(zero), Ok(Angle::default()));
    }
    assert_eq!(decode_angle(b"0.0000005"), Ok(Angle::from_microdegrees(1)));
    assert_eq!(decode_angle(b"-0.0000005"), Ok(Angle::from_microdegrees(-1)));
}

/// Angle range accepts 360 degrees and refuses more.
#[test]
fn angle_range_accepts_360_degrees_and_refuses_more() {
    assert_eq!(decode_angle(b"3.60000000000000E+0002"), Ok(Angle::from_microdegrees(360_000_000)));
    assert_eq!(decode_angle(b"-360"), Ok(Angle::from_microdegrees(-360_000_000)));
    assert_eq!(decode_angle(b"359.9999999"), Ok(Angle::from_microdegrees(360_000_000)));
    assert_eq!(decode_angle(b"-359.9999999"), Ok(Angle::from_microdegrees(-360_000_000)));
    // Rounding cannot move an out-of-range value onto the limit.
    for value in [&b"3.600000001E+0002"[..], b"-360.0000001", b"361", b"-361", b"1.0E+0064"] {
        assert!(matches!(decode_angle(value), Err(ValueProblem::OutOfRange { .. })), "{:?}", String::from_utf8_lossy(value));
    }
    for value in [&b"9.0E"[..], b"9.0E+65", b"9.0E1.5", b"0E+65", b"E+0002", b"nan", b""] {
        assert!(matches!(decode_angle(value), Err(ValueProblem::Malformed { .. })), "{:?}", String::from_utf8_lossy(value));
    }
}

/// Flags words and integers refuse other values.
#[test]
fn flags_words_and_integers_refuse_other_values() {
    let records = records(b"|KIND=Pad|PLATED=YES|PASTEMODE=Auto|COUNT=7.5|BIG=9223372036854775808\r\n");
    let pad = &records[0];
    assert_eq!(pad.flag("PLATED").unwrap_err().problem, ValueProblem::UnknownWord { allowed: vec!["TRUE", "FALSE"] });
    assert_eq!(pad.word("PASTEMODE", PASTE_MODES).unwrap_err().problem, ValueProblem::UnknownWord { allowed: vec!["Rule", "Manual", "None"] });
    assert_eq!(pad.integer("COUNT").unwrap_err().problem, ValueProblem::Malformed { expected: "a whole number" });
    assert!(matches!(pad.integer("BIG").unwrap_err().problem, ValueProblem::OutOfRange { .. }));
}

/// Whole numbers contain only an optional sign and digits, even if a fraction would be zero.
#[test]
fn whole_numbers_reject_decimal_points() {
    for value in [&b"7."[..], b"7.0", b".0", b"-7.000", b"7e0", b"+", b" 7"] {
        assert_eq!(decode_integer(value), Err(ValueProblem::Malformed { expected: "a whole number" }));
    }
    assert_eq!(decode_integer(b"+007"), Ok(7));
    assert_eq!(decode_integer(b"-9223372036854775808"), Ok(i64::MIN));
    assert_eq!(decode_integer(b"9223372036854775807"), Ok(i64::MAX));
}

/// Presence and error quoting follow the framed bytes, not the rendered UTF-8 length.
#[test]
fn empty_missing_and_truncated_text_are_distinct() {
    let mut source = b"|KIND=Note|EMPTY=|BAD=".to_vec();
    source.extend([b'a'; 63]);
    source.extend_from_slice(b"\xffTAIL\r\n");
    let framed = records(&source);
    let record = &framed[0];
    assert_eq!(record.text("EMPTY").unwrap().as_deref(), Some(""));
    assert_eq!(record.text("MISSING").unwrap(), None);
    let error = record.text("BAD").unwrap_err();
    assert_eq!(error.problem, ValueProblem::NotUtf8);
    assert_eq!(error.value, format!("{}\u{fffd}", "a".repeat(63)));
}

/// Text and character codes refuse invalid input.
#[test]
fn text_and_character_codes_refuse_invalid_input() {
    let records = records(b"|KIND=Text|TEXT=\xff\r\n");
    assert_eq!(records[0].text("TEXT").unwrap_err().problem, ValueProblem::NotUtf8);
    assert_eq!(decode_char_codes(b""), Ok(String::new()));
    assert_eq!(decode_char_codes(b"1114111"), Ok("\u{10FFFF}".into()));
    assert_eq!(decode_char_codes(b"55296"), Err(ValueProblem::InvalidCharCode));
    assert_eq!(decode_char_codes(b"1114112"), Err(ValueProblem::InvalidCharCode));
    for value in [&b"65,,66"[..], b"65,", b"A", b"12345678", b"-1"] {
        assert!(matches!(decode_char_codes(value), Err(ValueProblem::Malformed { .. })), "{:?}", String::from_utf8_lossy(value));
    }
}
