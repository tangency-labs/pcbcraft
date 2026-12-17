use super::*;
use crate::schematic_pdf::tests::{kids, objects};

/// Run the command and decode its PDF.
fn pdf(s: &mut Session, params: Value) -> (Value, Vec<u8>) {
    let reply = s.execute(EXPORT_PDF, &params).unwrap();
    assert_eq!(reply["file"]["encoding"], "base64");
    let bytes = base64::engine::general_purpose::STANDARD.decode(reply["file"]["contents"].as_str().unwrap()).unwrap();
    (reply, bytes)
}

/// Every sheet by default, one addressed sheet, and either print style give the writer's own
/// documents under a name that says which, and nothing is edited.
#[test]
fn the_command_draws_all_sheets_or_one_in_either_style() {
    let mut s = Session::default();
    s.apply("project.new", &json!({"name":"Power stage"})).unwrap();
    let revision = s.revision();
    s.apply(crate::sheets::CREATE_SHEET, &json!({"name":"Inputs","expected_revision":revision})).unwrap();
    s.apply(
        crate::PLACE_RESISTOR,
        &json!({"x_nm":0,"y_nm":0,"expected_revision":s.revision(),"sheet":s.project().unwrap().sheets().next().unwrap().target.sheet}),
    )
    .unwrap();
    let revision = s.revision();

    let (all, bytes) = pdf(&mut s, json!({}));
    assert_eq!((all["pages"].as_u64(), kids(&objects(&bytes)).len()), (Some(2), 2));
    assert!(all["file"]["name"].as_str().unwrap().ends_with("-Schematic.pdf"), "{}", all["file"]["name"]);
    assert_eq!(bytes, export_project_with_style(s.project().unwrap(), PrintStyle::Monochrome).unwrap());

    let inputs = s.project().unwrap().sheets().find(|sheet| sheet.name == "Inputs").unwrap().target;
    let (one, sheet) = pdf(&mut s, json!({"sheet":inputs.sheet}));
    assert_eq!(one["pages"], 1);
    assert!(one["file"]["name"].as_str().unwrap().ends_with("-Inputs.pdf"), "{}", one["file"]["name"]);
    assert_eq!(sheet, export_with_style(s.project().unwrap(), inputs, PrintStyle::Monochrome).unwrap());

    let (_, color) = pdf(&mut s, json!({"style":"color"}));
    assert_ne!(color, bytes);
    assert_eq!(pdf(&mut s, json!({"style":"monochrome"})).1, bytes);
    assert_eq!(s.revision(), revision);

    for params in [json!({"style":"sepia"}), json!({"sheet":uuid::Uuid::from_u128(9)})] {
        assert!(s.execute(EXPORT_PDF, &params).is_err(), "{params}");
    }
}
