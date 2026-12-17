//! USB data flows left to right through the protector, MCU and sensor bus.
use super::{
    demo_support::{Demo, point},
    library,
};
use serde_json::json;
use std::error::Error;
type Result<T> = std::result::Result<T, Box<dyn Error>>;

/// Mark intentionally unused package pins on the sheet.
fn unused(d: &mut Demo, r: &str, pins: &[u32]) -> Result<()> {
    for &n in pins {
        let p = d.session.project().ok_or("missing project")?;
        let s = p.symbols().iter().find(|s| s.id() == d.symbols[r]).ok_or("missing symbol")?;
        let pin = s.terminals().into_iter().find(|t| t.number() == n.to_string()).ok_or("missing pin")?;
        let target = p.no_connect_target(pin).ok_or("missing target")?;
        d.session.apply(pcbcraft_engine::no_connect::SET, &json!({"target":target,"marked":true,"expected_revision":d.session.revision()}))?;
    }
    Ok(())
}

/// Keep power symbols close to each circuit and draw the data paths explicitly.
pub(super) fn build() -> Result<Demo> {
    let mut d = Demo::new("Sensor node · MCU and I²C")?;
    library::install(&mut d.session)?;
    super::demo_support::models::install(&mut d.session, "sensor-node")?;
    for (r, id, value, x, y) in [
        ("U1", "stm32g0b1", "STM32G0B1KET6", 0, 4),
        ("U2", "bme280", "BME280", 48, -5),
        ("U3", "lp5907", "LP5907-3.3", -50, -27),
        ("U4", "usblc6", "USBLC6-2SC6", -47, 1),
        ("J1", "usb4105", "USB-C", -82, 3),
        ("J3", "gpio", "GPIO", -37, 18),
        ("J4", "swd", "Cortex SWD", 18, 36),
    ] {
        d.place(r, "sensor-demo", id, value, (x, y, 0, false))?;
    }
    unused(&mut d, "U1", &[1, 2, 3, 10, 11, 12, 15, 16, 17, 18, 19, 20, 21, 26, 27, 28, 29, 32])?;
    unused(&mut d, "J4", &[6, 7, 8])?;
    unused(&mut d, "U3", &[4])?;
    unused(&mut d, "J1", &[7, 8])?;
    d.place("J2", "basic-components", "header-4", "Qwiic", (82, -17, 0, false))?;
    for (r, x, y, value, rotation) in [
        ("R1", -55, 17, "5.1k", 270),
        ("R2", -65, 17, "5.1k", 270),
        ("R3", 21, -18, "4.7k", 270),
        ("R4", 31, -18, "4.7k", 270),
        ("R5", 31, 16, "1k", 0),
        ("R6", 31, 27, "1k", 0),
    ] {
        d.place(r, "basic-components", "resistor-iec", value, (x, y, rotation, false))?;
    }
    for (c, x, y, value) in [
        ("C1", -65, -22, "1uF"),
        ("C2", -38, -22, "2.2uF"),
        ("C3", -30, -22, "100nF"),
        ("C5", 39, -23, "100nF"),
        ("C6", 62, -23, "100nF"),
        ("C7", -22, -22, "4.7uF"),
    ] {
        d.place(c, "basic-components", "capacitor", value, (x, y, 270, false))?;
    }
    d.place("C4", "basic-components", "capacitor", "100nF", (-24, 8, 180, false))?;
    for (i, y, color) in [("D1", 16, "Green"), ("D2", 27, "Amber")] {
        d.place(i, "basic-components", "led", color, (44, y, 0, false))?;
    }
    for (r, x, y) in [("PWR1", -30, -33), ("PWR2", 31, -33), ("PWR3", 72, -25), ("PWR4", 36, 34), ("PWR24", -44, 13)] {
        d.place(r, "power", "3v3", "+3V3", (x, y, 0, false))?;
    }
    for (r, x, y) in [
        ("PWR5", -82, 21),
        ("PWR6", -55, 25),
        ("PWR7", -65, 25),
        ("PWR8", -65, -16),
        ("PWR9", -50, -16),
        ("PWR10", -38, -16),
        ("PWR11", -30, -16),
        ("PWR12", -22, -16),
        ("PWR13", -49, 13),
        ("PWR14", -21, -6),
        ("PWR15", -30, 10),
        ("PWR16", 39, -16),
        ("PWR17", 62, -16),
        ("PWR18", 44, 7),
        ("PWR19", 56, 7),
        ("PWR20", 65, -13),
        ("PWR21", 53, 20),
        ("PWR22", 53, 31),
        ("PWR23", 18, 47),
        ("PWR25", -47, 24),
    ] {
        d.place(r, "power", "gnd", "GND", (x, y, 0, false))?;
    }
    // Power from the connector to the LDO, with EN strapped to VBUS.
    d.wire(d.pin("J1", "1")?, d.pin("U3", "1")?, &[(-69, -5), (-69, -29)])?;
    d.wire(d.pin("U3", "3")?, point(-61, -29), &[(-61, -25)])?;
    d.label("VBUS", -66, -29)?;
    d.wire(d.pin("U3", "5")?, point(-17, -29), &[])?;
    d.wire(d.pin("PWR1", "1")?, point(-30, -29), &[])?;
    for (r, x, y, ground) in [("C1", -65, -29, "PWR8"), ("C2", -38, -29, "PWR10"), ("C3", -30, -29, "PWR11"), ("C7", -22, -29, "PWR12")] {
        d.wire(d.pin(r, "1")?, point(x, y), &[])?;
        d.wire(d.pin(r, "2")?, d.pin(ground, "1")?, &[])?;
    }
    d.wire(d.pin("U1", "4")?, point(-17, -29), &[(-17, -11)])?;
    d.wire(d.pin("U1", "5")?, d.pin("PWR14", "1")?, &[(-21, -8)])?;
    d.wire(d.pin("U3", "2")?, d.pin("PWR9", "1")?, &[])?;
    // Separate Type-C CC pull-downs and a flow-through USB protection array.
    for (j, a, b, m, y, net) in [("2", "6", "1", "23", -1, "USB_DP"), ("3", "4", "3", "22", 2, "USB_DM")] {
        d.wire(d.pin("J1", j)?, d.pin("U4", a)?, &[])?;
        d.wire(d.pin("U4", b)?, d.pin("U1", m)?, &[])?;
        d.label(net, -33, y)?;
    }
    d.wire(d.pin("U4", "5")?, point(-51, -10), &[])?;
    d.label("VBUS", -51, -10)?;
    d.wire(d.pin("U4", "2")?, d.pin("PWR13", "1")?, &[(-47, 11), (-49, 11)])?;
    d.wire(d.pin("J1", "6")?, d.pin("PWR5", "1")?, &[])?;
    for (pin, r, x, y, g) in [("4", "R1", -55, 6, "PWR6"), ("5", "R2", -65, 10, "PWR7")] {
        d.wire(d.pin("J1", pin)?, d.pin(r, "1")?, &[(x, y)])?;
        d.wire(d.pin(r, "2")?, d.pin(g, "1")?, &[])?;
    }
    // Sensor supply, address strap, bus pull-ups and expansion port.
    d.wire(point(21, -29), point(62, -29), &[])?;
    d.wire(d.pin("PWR2", "1")?, point(31, -29), &[])?;
    for (c, x, g) in [("C5", 39, "PWR16"), ("C6", 62, "PWR17")] {
        d.wire(d.pin(c, "1")?, point(x, -29), &[])?;
        d.wire(d.pin(c, "2")?, d.pin(g, "1")?, &[])?;
    }
    d.wire(d.pin("U2", "6")?, point(35, -29), &[(35, -11)])?;
    d.wire(d.pin("U2", "8")?, point(59, -29), &[(59, -11)])?;
    d.wire(d.pin("U2", "2")?, point(59, -11), &[(59, -9)])?;
    d.wire(d.pin("U2", "1")?, d.pin("PWR18", "1")?, &[])?;
    d.wire(d.pin("U2", "7")?, d.pin("PWR19", "1")?, &[(51, 5), (56, 5)])?;
    d.wire(d.pin("U2", "5")?, point(56, 5), &[(60, -1), (60, 5)])?;
    for (pin, t, r, x, y, name, h, hy) in [("31", "3", "R3", 21, -7, "SDA", "3", -16), ("30", "4", "R4", 31, -3, "SCL", "4", -14)] {
        d.wire(d.pin("U1", pin)?, d.pin("U2", t)?, &[])?;
        d.wire(d.pin(r, "1")?, point(x, -29), &[])?;
        d.wire(d.pin(r, "2")?, point(x, y), &[])?;
        d.label(name, 15, y)?;
        d.wire(d.pin("J2", h)?, point(67, hy), &[])?;
        d.label(name, 67, hy)?;
    }
    d.wire(d.pin("J2", "2")?, d.pin("PWR3", "1")?, &[(72, -18)])?;
    d.wire(d.pin("J2", "1")?, d.pin("PWR20", "1")?, &[(65, -20)])?;
    // Active-high status indicators and debug signals.
    for (pin, r, led, y, x, g) in [("13", "R5", "D1", 16, 25, "PWR21"), ("14", "R6", "D2", 27, 23, "PWR22")] {
        d.wire(d.pin("U1", pin)?, d.pin(r, "1")?, &[(x, if y == 16 { 7 } else { 12 }), (x, y)])?;
        d.wire(d.pin(r, "2")?, d.pin(led, "1")?, &[])?;
        d.wire(d.pin(led, "2")?, d.pin(g, "1")?, &[(53, y)])?;
    }
    d.wire(d.pin("U1", "6")?, point(-18, 12), &[])?;
    d.wire(d.pin("C4", "1")?, point(-18, 12), &[(-18, 8)])?;
    d.wire(d.pin("C4", "2")?, d.pin("PWR15", "1")?, &[(-30, 8)])?;
    d.label("NRST", -18, 12)?;
    // Break out three adjacent GPIOs directly from the MCU.
    d.wire(d.pin("J3", "1")?, d.pin("PWR24", "1")?, &[])?;
    d.wire(d.pin("J3", "2")?, d.pin("PWR25", "1")?, &[(-47, 20)])?;
    for (pin, gpio, name, y) in [("7", "3", "PA0", 16), ("8", "4", "PA1", 18), ("9", "5", "PA2", 20)] {
        d.wire(d.pin("J3", gpio)?, d.pin("U1", pin)?, &[])?;
        d.label(name, -22, y)?;
    }
    // Cortex 10-pin SWD. Ground detect shares the local ground return.
    d.wire(d.pin("J4", "1")?, d.pin("PWR4", "1")?, &[(30, 31), (30, 36), (36, 36)])?;
    d.wire(d.pin("J4", "5")?, d.pin("PWR23", "1")?, &[])?;
    for (pin, x) in [("3", 14), ("9", 22)] {
        d.wire(d.pin("J4", pin)?, point(18, 46), &[(x, 46)])?;
    }
    d.wire(d.pin("J4", "2")?, d.pin("U1", "24")?, &[(-4, 37)])?;
    d.wire(d.pin("J4", "4")?, d.pin("U1", "25")?, &[(4, 35)])?;
    d.wire(d.pin("J4", "10")?, point(5, 40), &[])?;
    for (n, y) in [("SWDIO", 37), ("SWCLK", 35), ("NRST", 40)] {
        d.label(n, 5, y)?;
    }
    Ok(d)
}
