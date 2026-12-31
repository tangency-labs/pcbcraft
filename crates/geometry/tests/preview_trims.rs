//! A quadratic seam with nonuniform speed needs a fitted trim on the cylinder.
#![cfg(any(not(target_arch = "wasm32"), feature = "wasm-kernel"))]

#[test]
fn preview_fits_the_seam_but_preserves_exact_reader_refusals() {
    let cylinder = include_str!("fixtures/step/cylinder.step").replace(
        "#34=LINE('',#31,#33);",
        "#100=CARTESIAN_POINT('',(14.,-3.,6.9));\n#34=B_SPLINE_CURVE_WITH_KNOTS('',2,(#31,#100,#12),.UNSPECIFIED.,.F.,.F.,(3,3),(0.,1.),.UNSPECIFIED.);",
    );
    let exact = pcbcraft_geometry::read_step(cylinder.as_bytes()).unwrap();
    assert_eq!(exact.refused.len(), 1);
    let preview = pcbcraft_geometry::read_step_preview(cylinder.as_bytes()).unwrap();
    assert!(preview.refused.is_empty(), "{:?}", preview.refused);
    assert_eq!(preview.bodies.len(), 1);
    let bounded = |text: &str| pcbcraft_geometry::read_step_bounded(text.as_bytes(), Default::default(), &|| false).unwrap().unwrap();
    let read = bounded(&cylinder);
    assert_eq!((read.bodies.len(), read.refused.len()), (1, 0), "{:?}", read.refused);
    let detached = cylinder.replace("(14.,-3.,6.9)", "(16.,-3.,6.9)");
    let preview = pcbcraft_geometry::read_step_preview(detached.as_bytes()).unwrap();
    assert_eq!(preview.refused.len(), 1);
    assert_eq!(bounded(&detached).refused.len(), 1);
}
