//! The bounded reader names recognized geometry it has no decoder for, and leaves out
//! construction geometry and tessellations that only repeat the bodies it read.
#![cfg(any(not(target_arch = "wasm32"), feature = "wasm-kernel"))]
// The reading helper is not a #[test] function; a refused read fails the test.
#![allow(clippy::unwrap_used)]

use pcbcraft_geometry::{ErrorCode, StepRead, StepReadLimits, read_step_bounded};

/// Read the box fixture with `entities` added and `items` listed beside its solid (`#159`, whose
/// closed shell is `#158` and first face `#57`).
fn read(entities: &str, items: &str) -> StepRead {
    let text = include_str!("fixtures/step/box.step")
        .replace("('box',(#159,#167),#9)", &format!("('box',(#159{items},#167),#9)"))
        .replace("#169=SHAPE_DEFINITION", &format!("{entities}#169=SHAPE_DEFINITION"));
    assert!(text.contains(entities) && text.contains(&format!("#159{items},#167")));
    let read = read_step_bounded(text.as_bytes(), StepReadLimits::default(), &|| false).unwrap().unwrap();
    assert_eq!(read.bodies.len(), 1, "the supported solid is still read");
    read
}

const TRIANGLE: &str = "#901=COORDINATES_LIST('',3,((0.,0.,0.),(1.,0.,0.),(0.,1.,0.)));
#902=TRIANGULATED_SURFACE_SET('',#901,3,((0.,0.,1.)),(),((1,2,3)));\n";

#[test]
fn unsupported_step_geometry_is_refused_by_name() {
    let cases = [
        // Solids, listed by the representation or by nothing.
        ("#900=TESSELLATED_SOLID('',(),$);\n", ",#900", "TESSELLATED_SOLID"),
        ("#900=TESSELLATED_SHELL('',(),$);\n", ",#900", "TESSELLATED_SHELL"),
        ("#900=EXTRUDED_AREA_SOLID('',$,$,$,1.);\n", ",#900", "EXTRUDED_AREA_SOLID"),
        ("#900=EXTRUDED_AREA_SOLID('',$,$,$,1.);\n", "", "EXTRUDED_AREA_SOLID"),
        ("#900=BLOCK('',$,1.,1.,1.);\n", ",#900", "BLOCK"),
        ("#900=FACE_BASED_SURFACE_MODEL('',());\n", ",#900", "FACE_BASED_SURFACE_MODEL"),
        // A complex instance the reader does not take for a solid.
        ("#900=(GEOMETRIC_REPRESENTATION_ITEM()MANIFOLD_SOLID_BREP(#158)REPRESENTATION_ITEM(''));\n", ",#900", "MANIFOLD_SOLID_BREP"),
        // A shell that no body uses.
        ("#900=OPEN_SHELL('',(#57));\n", ",#900", "OPEN_SHELL"),
        ("#900=OPEN_SHELL('',(#57));\n", "", "OPEN_SHELL"),
        // Bare surfaces, alone and in a set.
        ("#900=RECTANGULAR_TRIMMED_SURFACE('',#56,0.,1.,0.,1.,.T.,.T.);\n", ",#900", "RECTANGULAR_TRIMMED_SURFACE"),
        ("#900=CURVE_BOUNDED_SURFACE('',#56,(),.T.);\n#903=GEOMETRIC_SET('',(#900));\n", ",#903", "CURVE_BOUNDED_SURFACE"),
    ];
    for (entities, items, name) in cases {
        let read = read(entities, items);
        assert_eq!(read.refused.len(), 1, "{entities}{:?}", read.refused);
        let refused = &read.refused[0];
        assert_eq!((refused.entity, refused.code), (900, ErrorCode::ModelUnsupportedEntity), "{entities}");
        assert!(refused.message.starts_with(name), "{}", refused.message);
    }
    let triangles = read(&format!("{TRIANGLE}#903=TESSELLATED_GEOMETRIC_SET('',(#902));\n"), ",#903");
    assert_eq!(triangles.refused.iter().map(|item| item.entity).collect::<Vec<_>>(), [902]);
}

#[test]
fn step_geometry_that_hides_no_missing_body_is_accepted() {
    let cases = [
        // Tessellations of the exact solid and of its shell.
        ("#900=TESSELLATED_SOLID('',(),#159);\n", ",#900"),
        ("#900=TESSELLATED_SHELL('',(),#158);\n", ",#900"),
        // A face of the solid, listed again for a tolerance or a style.
        ("", ",#57"),
        // Construction planes and an annotation's triangles.
        ("#900=GEOMETRIC_SET('',(#56,#164));\n", ",#900"),
        ("#900=GEOMETRIC_CURVE_SET('',(#164));\n", ",#900"),
        (TRIANGLE, ""),
    ];
    for (entities, items) in cases {
        let read = read(entities, items);
        assert!(read.refused.is_empty(), "{entities}{:?}", read.refused);
    }
}
