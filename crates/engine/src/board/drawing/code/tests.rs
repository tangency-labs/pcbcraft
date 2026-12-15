//! The painted rectangles reproduce the encoder's modules exactly, in every orientation.

use super::*;

const MODULE: i64 = 300_000;

fn code(content: &str) -> Code {
    Code {
        symbology: Symbology::Qr,
        content: content.into(),
        error_correction: ErrorCorrection::Medium,
        module_nm: MODULE,
        rotation_deg: 0,
        mirrored: false,
        inverted: false,
    }
}

/// Sample the middle of every module in the symbol and its quiet zone, row by row.
fn sample(code: &Code, centre: Point) -> Vec<Vec<bool>> {
    let (bounds, ink) = (code.bounds(centre).unwrap(), code.ink(centre));
    let count = (bounds.max.x_nm - bounds.min.x_nm) / MODULE;
    let middle = |index: i64| index * MODULE + MODULE / 2;
    (0..count)
        .map(|row| {
            (0..count)
                .map(|column| {
                    let (x, y) = (bounds.min.x_nm + middle(column), bounds.min.y_nm + middle(row));
                    let hits = ink.iter().filter(|r| r.min.x_nm < x && x < r.max.x_nm && r.min.y_nm < y && y < r.max.y_nm).count();
                    assert!(hits <= 1, "two rectangles overlap");
                    hits == 1
                })
                .collect()
        })
        .collect()
}

/// The painted modules are the encoder's dark modules, with a clear quiet zone around them.
#[test]
fn painted_modules_match_the_encoder_and_leave_the_quiet_zone_clear() {
    let code = code("https://example.com/board?rev=A");
    let encoded = QrCode::encode_text(&code.content, QrCodeEcc::Medium).unwrap();
    let modules = sample(&code, Point { x_nm: 12_345_678, y_nm: -7_654_321 });
    assert_eq!(modules.len() as i32, encoded.size() + 2 * QUIET_MODULES as i32);
    for (row, line) in modules.iter().enumerate() {
        for (column, &dark) in line.iter().enumerate() {
            let quiet = QUIET_MODULES as i32;
            assert_eq!(dark, encoded.get_module(column as i32 - quiet, row as i32 - quiet), "row {row}, column {column}");
        }
    }
}

/// A quarter turn goes counter-clockwise like board text, mirroring reverses each row before any
/// turn, and inverting paints exactly the other modules.
#[test]
fn turning_mirroring_and_inverting_transform_the_same_symbol() {
    let centre = Point { x_nm: 0, y_nm: 0 };
    let plain = sample(&code("PCB"), centre);
    let count = plain.len();
    let turned = sample(&Code { rotation_deg: 90, ..code("PCB") }, centre);
    let mirrored = sample(&Code { mirrored: true, ..code("PCB") }, centre);
    let both = sample(&Code { rotation_deg: 90, mirrored: true, ..code("PCB") }, centre);
    let inverted = sample(&Code { inverted: true, ..code("PCB") }, centre);
    for row in 0..count {
        for column in 0..count {
            assert_eq!(turned[count - 1 - column][row], plain[row][column], "a counter-clockwise turn");
            assert_eq!(both[count - 1 - column][row], mirrored[row][column], "a turn after mirroring");
            assert_eq!(mirrored[row][count - 1 - column], plain[row][column], "a mirrored row");
            assert_ne!(inverted[row][column], plain[row][column], "an inverted module");
        }
    }
    let opposite = sample(&Code { rotation_deg: 180, ..code("PCB") }, centre);
    assert_eq!(opposite, plain.iter().rev().map(|row| row.iter().rev().copied().collect::<Vec<_>>()).collect::<Vec<_>>());
}

/// Text that cannot be drawn is refused with its reason, and one that can is accepted whole.
#[test]
fn settings_outside_the_supported_range_are_refused() {
    code("PCB").validate().unwrap();
    code(&"x".repeat(MAX_CONTENT_BYTES)).validate().unwrap();
    for refused in [
        code(""),
        code(&"x".repeat(MAX_CONTENT_BYTES + 1)),
        Code { module_nm: MIN_MODULE_NM - 1, ..code("PCB") },
        Code { module_nm: MAX_MODULE_NM + 1, ..code("PCB") },
        Code { rotation_deg: 45, ..code("PCB") },
    ] {
        refused.validate().unwrap_err();
    }
}

/// Default settings stay out of the saved record, and an unknown setting is not ignored.
#[test]
fn the_saved_record_holds_only_the_text_and_its_settings() {
    let value = serde_json::to_value(code("PCB")).unwrap();
    assert_eq!(value, serde_json::json!({"symbology": "qr", "content": "PCB", "error_correction": "medium", "module_nm": MODULE}));
    assert_eq!(serde_json::from_value::<Code>(value).unwrap(), code("PCB"));
    serde_json::from_value::<Code>(serde_json::json!({"symbology": "qr", "content": "PCB", "module_nm": MODULE, "modules": []})).unwrap_err();
}
