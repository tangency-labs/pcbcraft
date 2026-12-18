//! Original example-specific drawings; no third-party symbol or footprint assets are embedded.
use pcbcraft_engine::{
    Session,
    library::sources::{Documents, NativeSource},
};
use std::{error::Error, sync::Arc};

/// Load the exact example records through the normal bounded native source validator.
pub(super) fn install(session: &mut Session) -> Result<(), Box<dyn Error>> {
    let documents: Documents = [
        ("library.json", include_str!("../../../../examples/sensor-node-library/library.json")),
        ("symbols/stm32g0b1.json", include_str!("../../../../examples/sensor-node-library/symbols/stm32g0b1.json")),
        ("symbols/bme280.json", include_str!("../../../../examples/sensor-node-library/symbols/bme280.json")),
        ("symbols/usb4105.json", include_str!("../../../../examples/sensor-node-library/symbols/usb4105.json")),
        ("symbols/usblc6.json", include_str!("../../../../examples/sensor-node-library/symbols/usblc6.json")),
        ("symbols/lp5907.json", include_str!("../../../../examples/sensor-node-library/symbols/lp5907.json")),
        ("symbols/swd.json", include_str!("../../../../examples/sensor-node-library/symbols/swd.json")),
        ("symbols/gpio.json", include_str!("../../../../examples/sensor-node-library/symbols/gpio.json")),
        ("footprints/mini-swd.json", include_str!("../../../../examples/sensor-node-library/footprints/mini-swd.json")),
        ("footprints/bme280.json", include_str!("../../../../examples/sensor-node-library/footprints/bme280.json")),
        ("footprints/lqfp-32-7x7-st.json", include_str!("../../../../examples/sensor-node-library/footprints/lqfp-32-7x7-st.json")),
        ("footprints/usb4105.json", include_str!("../../../../examples/sensor-node-library/footprints/usb4105.json")),
        ("footprints/sot23-6.json", include_str!("../../../../examples/sensor-node-library/footprints/sot23-6.json")),
        ("footprints/sot-23-5-ti-dbv0005a.json", include_str!("../../../../examples/sensor-node-library/footprints/sot-23-5-ti-dbv0005a.json")),
        ("footprints/sm04b-srss-tb.json", include_str!("../../../../examples/sensor-node-library/footprints/sm04b-srss-tb.json")),
        ("footprints/header-1x05-254.json", include_str!("../../../../examples/sensor-node-library/footprints/header-1x05-254.json")),
    ]
    .into_iter()
    .map(|(p, b)| (p.to_owned(), b.to_owned()))
    .collect();
    session.install_library_source("sensor-demo", Arc::new(NativeSource::load(&documents)?))?;
    Ok(())
}
