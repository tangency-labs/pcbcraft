//! A synthetic ASCII board read in full, with its read rate, time and peak memory checked.
//!
//! The board is generated in memory from repeating synthetic records of the forms the reader
//! handles: tracks, arcs, pads, vias, multi-line texts, regions with vertices, components and
//! one unknown kind. Reading it frames every record, decodes every read property and takes the
//! inventory, then serialises the inventory as the import report would.
//!
//! `PCBCRAFT_ALTIUM_ASCII_BOARD_MB` sets the target size in megabytes (1–200). The default,
//! 2 MB, checks only the result. With the variable set, the run also
//! enforces the ceilings and fails above any of them: a read rate of at least 20 MB/s, a read
//! with report in at most 60 s and peak resident memory of at most 2 GB (Linux). The full size
//! runs on request in an optimised build:
//!
//! ```sh
//! PCBCRAFT_ALTIUM_ASCII_BOARD_MB=200 cargo test --release -p pcbcraft-altium-ascii --test ascii_board_size
//! ```

use std::fmt::Write as _;
use std::process::ExitCode;
use std::time::Instant;

use pcbcraft_altium_ascii::framing::{Dialect, Limits, Record, Records};
use pcbcraft_altium_ascii::inventory::{Catalog, Class, Coverage, Inventory, InventoryBuilder};
use pcbcraft_altium_ascii::values::ValueError;

/// The size variable.
const SIZE_VARIABLE: &str = "PCBCRAFT_ALTIUM_ASCII_BOARD_MB";
/// The size when the variable is unset, in megabytes.
const DEFAULT_MB: u64 = 2;
/// The slowest accepted read rate, in megabytes a second.
const MIN_RATE_MB_S: f64 = 20.0;
/// The longest accepted read with report, in seconds.
const MAX_READ_S: f64 = 60.0;
/// The most peak resident memory accepted, in bytes.
const MAX_PEAK_BYTES: u64 = 2_000_000_000;

/// How each property of a kind is read: its name and the decoder used.
#[derive(Clone, Copy)]
enum Form {
    Length,
    Fine,
    Angle,
    Flag,
    Integer,
    Text,
}

/// The read record kinds, and the name and form of each property read on them.
const READ: &[(&str, &[(&str, Form)])] = &[
    ("Board", &[("VERSION", Form::Text), ("ORIGINX", Form::Length), ("ORIGINY", Form::Length)]),
    (
        "Track",
        &[
            ("LAYER", Form::Text),
            ("NET", Form::Integer),
            ("WIDTH", Form::Length),
            ("X1", Form::Length),
            ("Y1", Form::Length),
            ("X2", Form::Length),
            ("Y2", Form::Length),
        ],
    ),
    (
        "Arc",
        &[
            ("LAYER", Form::Text),
            ("LOCATION.X", Form::Length),
            ("LOCATION.Y", Form::Length),
            ("RADIUS", Form::Length),
            ("STARTANGLE", Form::Angle),
            ("ENDANGLE", Form::Angle),
            ("WIDTH", Form::Length),
        ],
    ),
    (
        "Pad",
        &[
            ("NAME", Form::Text),
            ("X", Form::Length),
            ("Y", Form::Length),
            ("XSIZE", Form::Length),
            ("YSIZE", Form::Length),
            ("ROTATION", Form::Angle),
            ("PLATED", Form::Flag),
        ],
    ),
    ("Via", &[("X", Form::Length), ("Y", Form::Length), ("DIAMETER", Form::Length), ("HOLESIZE", Form::Length)]),
    ("Text", &[("X", Form::Length), ("Y", Form::Length), ("HEIGHT", Form::Length), ("ROTATION", Form::Angle), ("TEXT", Form::Text)]),
    (
        "Region",
        &[
            ("LAYER", Form::Text),
            ("V0X", Form::Fine),
            ("V0Y", Form::Fine),
            ("V1X", Form::Fine),
            ("V1Y", Form::Fine),
            ("V2X", Form::Fine),
            ("V2Y", Form::Fine),
        ],
    ),
    ("Component", &[("PATTERN", Form::Text), ("X", Form::Length), ("Y", Form::Length), ("ROTATION", Form::Angle), ("LOCKED", Form::Flag)]),
];

/// A catalog that reads every property in [`READ`] and knows a track's UNIONINDEX without reading it.
fn catalog() -> Catalog {
    let mut catalog = Catalog::new();
    for (kind, properties) in READ {
        catalog = catalog.with_kind(kind, Coverage::Read);
        for (property, _) in *properties {
            catalog = catalog.with_property(kind, property, Coverage::Read);
        }
    }
    catalog.with_property("Track", "UNIONINDEX", Coverage::KnownNotRead)
}

/// The dialect of the generated board: records named by `KIND`, with multi-line `TEXT`.
fn dialect() -> Dialect {
    Dialect::new().with_kind_property("KIND").with_multi_line_property("TEXT")
}

/// Records in one repeating group, the unknown kind included.
const GROUP_RECORDS: u64 = 9;

/// Appends one group of records, with coordinates that vary by `index`.
fn group(text: &mut String, index: u64) -> Result<(), std::fmt::Error> {
    let x = 1000 + index % 9000;
    let y = 2000 + index % 7000;
    let quarter = index % 4 * 90;
    writeln!(text, "|KIND=Track|LAYER=TOP|NET={}|WIDTH=10mil|X1={x}.25mil|Y1={y}mil|X2={}.5mil|Y2={y}mil|UNIONINDEX=0\r", index % 512, x + 100)?;
    writeln!(
        text,
        "|KIND=Arc|LAYER=BOTTOM|LOCATION.X={x}mil|LOCATION.Y={y}.125mil|RADIUS=25.4mil|STARTANGLE=0.00000000000000E+0000|ENDANGLE=9.00000000000000E+0001|WIDTH=8mil\r"
    )?;
    writeln!(text, "|KIND=Pad|NAME={}|X={x}mil|Y={y}mil|XSIZE=60mil|YSIZE=40mil|ROTATION={quarter}.0|PLATED=TRUE\r", index % 64 + 1)?;
    writeln!(text, "|KIND=Via|X={x}mil|Y={}mil|DIAMETER=24mil|HOLESIZE=12mil\r", y + 50)?;
    writeln!(text, "|KIND=Text|X={x}mil|Y={y}mil|HEIGHT=40mil|ROTATION=0.0|TEXT=R{index}\r\nsecond line\r")?;
    writeln!(
        text,
        "|KIND=Region|LAYER=TOP|V0X={x}0000.000000|V0Y={y}0000.500000|V1X={x}5000.250000|V1Y={y}0000.500000|V2X={x}5000.250000|V2Y={y}5000.125000\r"
    )?;
    // Two records on one line, the second without a leading bar.
    writeln!(text, "|KIND=Component|PATTERN=0603|X={x}mil|Y={y}mil|ROTATION=1.80000000000000E+0002|LOCKED=FALSE|KIND=Hologram|DEPTH=3\r")?;
    writeln!(text, "KIND=Via|X={}mil|Y={y}mil|DIAMETER=20mil|HOLESIZE=10mil\r", x + 50)
}

/// A board of at least `bytes` bytes: one board record and whole groups.
fn board(bytes: u64) -> Result<(String, u64), std::fmt::Error> {
    let mut text = String::with_capacity(usize::try_from(bytes).unwrap_or(0).saturating_add(4096));
    writeln!(text, "|KIND=Board|VERSION=5.01|ORIGINX=0mil|ORIGINY=0mil\r")?;
    let mut groups = 0;
    while (text.len() as u64) < bytes {
        group(&mut text, groups)?;
        groups += 1;
    }
    Ok((text, groups))
}

/// Decodes every read property of a record with its form.
fn decode(record: &Record) -> Result<u64, ValueError> {
    let Some((_, properties)) = record.kind().and_then(|kind| READ.iter().find(|(name, _)| name.as_bytes() == kind)) else {
        return Ok(0);
    };
    let mut decoded = 0;
    for (name, form) in *properties {
        let present = match form {
            Form::Length => record.length(name)?.is_some(),
            Form::Fine => record.fine_length(name)?.is_some(),
            Form::Angle => record.angle(name)?.is_some(),
            Form::Flag => record.flag(name)?.is_some(),
            Form::Integer => record.integer(name)?.is_some(),
            Form::Text => record.text(name)?.is_some(),
        };
        decoded += u64::from(present);
    }
    Ok(decoded)
}

/// Frames, decodes and inventories `text`, then serialises the inventory as a report.
fn read(text: &[u8], catalog: &Catalog) -> Result<(Inventory, u64, usize), String> {
    let dialect = dialect();
    let mut builder = InventoryBuilder::new(catalog, &dialect);
    let mut decoded = 0;
    for record in Records::new(text, dialect, Limits::default()) {
        let record = record.map_err(|e| e.to_string())?;
        decoded += decode(&record).map_err(|e| e.to_string())?;
        builder.add(&record);
    }
    let inventory = builder.finish();
    let report = serde_json::to_vec(&inventory).map_err(|e| e.to_string())?;
    Ok((inventory, decoded, report.len()))
}

/// Peak resident memory of this process in bytes (Linux only).
fn peak_bytes() -> Option<u64> {
    let status = std::fs::read_to_string("/proc/self/status").ok()?;
    let line = status.lines().find(|line| line.starts_with("VmHWM:"))?;
    line.split_whitespace().nth(1)?.parse::<u64>().ok().map(|kib| kib * 1024)
}

/// Builds and reads the board, checks the counts and, when the size was requested, the ceilings.
fn run() -> Result<(), String> {
    let requested = std::env::var_os(SIZE_VARIABLE);
    let megabytes = match &requested {
        None => DEFAULT_MB,
        Some(value) => value
            .to_str()
            .and_then(|s| s.parse::<u64>().ok())
            .filter(|size| (1..=200).contains(size))
            .ok_or_else(|| format!("{SIZE_VARIABLE} must be a whole number from 1 to 200"))?,
    };
    let start = Instant::now();
    let (text, groups) = board(megabytes * 1_000_000).map_err(|e| e.to_string())?;
    let build_s = start.elapsed().as_secs_f64();

    let catalog = catalog();
    let start = Instant::now();
    let (inventory, decoded, report_bytes) = read(text.as_bytes(), &catalog)?;
    let read_s = start.elapsed().as_secs_f64();
    let peak = peak_bytes();

    // One board record, eight records a group and one unknown record a group.
    let expected = 1 + groups * GROUP_RECORDS;
    if inventory.records != expected || inventory.records_of_class(Class::Unknown) != groups {
        return Err(format!(
            "read {} records, {} unknown; expected {expected}, {groups} unknown",
            inventory.records,
            inventory.records_of_class(Class::Unknown)
        ));
    }
    let expected_decoded = 3 + groups * (7 + 7 + 7 + 4 + 5 + 7 + 5 + 4);
    if decoded != expected_decoded {
        return Err(format!("decoded {decoded} values, expected {expected_decoded}"));
    }
    // The inventory also counts the KIND property on each read record.
    let expected_read = expected_decoded + expected - groups;
    if inventory.properties_read != expected_read {
        return Err(format!("inventoried {} read properties, expected {expected_read}", inventory.properties_read));
    }
    if inventory.properties_not_read.len() != 1 || inventory.properties_not_read[0].count != groups {
        return Err(format!("unexpected properties not read: {:?}", inventory.properties_not_read));
    }

    let size_mb = text.len() as f64 / 1e6;
    let rate = size_mb / read_s.max(f64::MIN_POSITIVE);
    let peak_text = peak.map_or_else(|| "unknown".to_string(), |bytes| format!("{:.0} MB", bytes as f64 / 1e6));
    println!(
        "ascii_board_size: {size_mb:.1} MB, {} records, {decoded} values, {report_bytes}-byte report; built in {build_s:.2} s, \
         read with report in {read_s:.2} s ({rate:.1} MB/s); peak resident memory {peak_text}, the text included",
        inventory.records
    );
    if requested.is_none() {
        return Ok(());
    }
    let mut over = Vec::new();
    if rate < MIN_RATE_MB_S {
        over.push(format!("read rate {rate:.1} MB/s is below {MIN_RATE_MB_S} MB/s"));
    }
    if read_s > MAX_READ_S {
        over.push(format!("read with report took {read_s:.1} s, over {MAX_READ_S} s"));
    }
    match peak {
        Some(bytes) if bytes > MAX_PEAK_BYTES => over.push(format!("peak memory {peak_text} is over 2 GB")),
        Some(_) => {}
        None => over.push("peak memory is unknown on this system".into()),
    }
    if over.is_empty() { Ok(()) } else { Err(over.join("; ")) }
}

/// Runs the measurement; a failure is printed and ends the process with a failure status.
fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("ascii_board_size: {error}");
            ExitCode::FAILURE
        }
    }
}
