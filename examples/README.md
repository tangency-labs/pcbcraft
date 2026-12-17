# Sensor node

The 42 × 28 mm, two-layer Sensor node demo connects a USB-C port to an
STM32G0B1 microcontroller and a BME280 temperature, humidity and pressure
sensor. Its 23 components share 21 nets. Follow the USB signals from J1
through U4 to the MCU, then follow SDA and SCL to the sensor. Each local
ground symbol joins the same GND net, which uses copper pours on both layers.

Home also offers the [two-transistor LED flasher](flasher.md) and
[STM32 LED Controller](stm32-led-controller.pc), a 30 × 19 mm board with three LEDs and a 2 mm radius at each corner.
Open any of the three demos in **3D render** on desktop to see the populated board.
Each project embeds its [STEP models](../ATTRIBUTION.md#example-project-component-models)
so the components appear offline. Sensor node uses simplified bodies for the USB-C connector,
debug header, sensor and ESD array. Verify fit and polarity against manufacturer drawings before using
these examples in a design.

Open [`sensor-node/project.json`](sensor-node/project.json) on desktop, or upload
[`sensor-node.pc`](sensor-node.pc) in the browser. Both forms carry exact native
symbol and footprint copies, so they open offline. Save a copy before editing.
All three demos are built into the app. Choose them under **Example projects**
on Home to open a fresh, unsaved copy that the first Save stores elsewhere.

| References | Role | Package |
| --- | --- | --- |
| U1 | STM32G0B1KET6 with USB on PA11/PA12 and I²C on PB6/PB7 | LQFP-32 |
| U2 | BME280 with CSB high for I²C and SDO low for address 0x76 | LGA-8 |
| U3 | LP5907-3.3 regulator enabled by VBUS | SOT-23-5 |
| U4 | USBLC6-2SC6 USB protection | SOT-23-6 |
| J1 | USB4105 power and USB 2.0 data | USB-C receptacle |
| J2 | Qwiic expansion (GND, 3.3 V, SDA, SCL) | [JST SH SM04B-SRSS-TB](https://www.jst.com/wp-content/uploads/2021/01/eSH.pdf), 1 mm side entry |
| J3 | GPIO expansion (3.3 V, GND, PA0, PA1, PA2) | 2.54 mm 1×5 header |
| J4 | Cortex SWD debug | 1.27 mm 2×5 SMT half-shrouded header, [Adafruit 4048](https://www.adafruit.com/product/4048) style |
| D1, D2 | Active-high status LEDs on PA6 and PA7 | 0402 |
| R1, R2 | Independent 5.1 kΩ pull-downs for CC1 and CC2 | 0603 |
| R3, R4 | 4.7 kΩ I²C pull-ups | 0603 |
| R5, R6 | 1 kΩ LED current limiting | 0603 |
| C1, C2 | Regulator input and output capacitors | 0603 |
| C3–C7 | MCU and sensor bypass, reset and bulk capacitance | 0603 |

J4 uses the [Cortex debug pinout](https://www.keil.com/files/download/smartfusion2.pdf#page=29)
for SWD. Pin 1 senses 3.3 V, pins 2 and 4 carry SWDIO and SWCLK, and pin 10
carries NRST. Pins 3, 5 and 9 connect to ground. Pins 6, 7 and 8 are unused.
The model and land pattern illustrate the connector and need verification
against the selected part before fabrication.

This editing example includes no firmware. The USB traces use paired routing
on the front layer. PCBcraft checks connectivity and clearances, but the
impedance, signal integrity and physical assembly have not been verified.
The board has not been built or tested.

The schematic groups power, indicators, controller, sensor, pullups and headers.
Local labels connect the groups, while capacitor wires have straight runs before
any corner. **Fit schematic** frames the drawing. Try selecting U1 and its wires,
using **G** to keep connections while moving, or **M** to disconnect and move,
then Undo. In **PCB Layout**, inspect pad correspondence, toggle copper layers,
and run **Analyze → DRC**; removing a track gives the check an edit to report.

## Sources and native library

The [example library](sensor-node-library/) contains original MIT OR Apache-2.0
symbols, recommended land geometry and original silk/courtyard drawings. See the manufacturer drawings for the
[STM32G0B1](https://www.st.com/resource/en/datasheet/stm32g0b1mb.pdf#page=36),
[BME280](https://www.bosch-sensortec.com/media/boschsensortec/downloads/datasheets/bst-bme280-ds002.pdf),
[USB4105](https://mm.digikey.com/Volume0/opasdata/d220001/medias/docus/5492/USB4105.pdf),
[LP5907](https://www.ti.com/lit/ds/symlink/lp5907.pdf) and
[USBLC6](https://www.st.com/resource/en/datasheet/usblc6-2.pdf).
The USB footprint trims the ends of the two outer ground lands facing the
locating holes by 0.05 mm for copper clearance. See the
[footprint library](../docs/libraries/footprint-library.md) for passive and header notices.

## Regenerate and verify

The generator reads the pinned part and model records from `sensor-node/library/`
and verifies STEP files by hash from `sensor-node/assets/`. Keep those inputs
in place while generating a new copy.

The [generator](../crates/engine/examples/sensor_demo.rs) composes schematic,
package assignment, placement and routing through ordinary revision-checked
commands. Sensor node and the flasher reuse the same command helpers and native folder/archive
encoder; the generator refuses existing output destinations and requires accepted
connectivity, complete routing and zero current design-rule findings before writing.

```sh
cargo run --locked -p pcbcraft-engine --example sensor_demo -- /tmp/pcbcraft-sensor-demo
cargo test --locked -p pcbcraft-engine --test sensor_demo
```

Open `/tmp/pcbcraft-sensor-demo/sensor-node/project.json` or its sibling archive.
The tests compare the distributed folder/archive, independently state all 21
nets and terminal mappings, and check native reopening, move/Undo/Redo and DRC.

## Refresh Home previews

Home ships a rendered PNG for each demo so opening the page does not unpack
projects or load STEP geometry. After changing a board or its models, run this
from the repository root on desktop and review the three pictures before committing.

```sh
PCBCRAFT_THUMBNAIL_TEST_DIR="$PWD/examples/previews" cargo test --locked -p pcbcraft-app --lib bundled_boards_make_3d_pictures
```
