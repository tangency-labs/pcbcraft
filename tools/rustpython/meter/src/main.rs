use anyhow::{Result, bail, ensure};
use std::{env, fs, time::Instant};
use wasmtime::{Config, Engine, Instance, Module, Store};

// A measurement guard, not a recommendation for plugin manifests.
const GUARD: u64 = 1_000_000_000_000;

fn load(engine: &Engine, bytes: &[u8]) -> Result<Module> {
    let module = Module::new(engine, bytes)?;
    if let Some(import) = module.imports().next() {
        bail!("unexpected import {}.{}", import.module(), import.name());
    }
    Ok(module)
}

fn measure(module: &Module, warm: bool, id: i32, label: &str, expected: i32) -> Result<()> {
    let mut store = Store::new(module.engine(), ());
    store.set_fuel(GUARD)?;
    let start = Instant::now();
    let instance = Instance::new(&mut store, module, &[])?;
    let ready = instance.get_typed_func::<(), i32>(&mut store, "ready")?;
    ensure!(ready.call(&mut store, ())? == i32::from(warm));
    let run = instance.get_typed_func::<i32, i32>(&mut store, "workload")?;
    let value = run.call(&mut store, id)?;
    let micros = start.elapsed().as_micros();
    let fuel = GUARD - store.get_fuel()?;
    println!("{label}\t{warm}\t{value}\t{fuel}\t{micros}");
    ensure!(value == expected, "{label}: expected {expected}, got {value}");
    Ok(())
}

fn main() -> Result<()> {
    let mut config = Config::new();
    config.consume_fuel(true);
    let engine = Engine::new(&config)?;
    let bytes = fs::read("plain.wasm")?;
    let plain = load(&engine, &bytes)?;
    match env::args().nth(1).as_deref() {
        Some("snapshot") => {
            let start = Instant::now();
            let snapshot = wizer::Wizer::new().run(&bytes)?;
            let micros = start.elapsed().as_micros();
            load(&engine, &snapshot)?;
            fs::write("snapshot.wasm", &snapshot)?;
            println!(
                "imports=0 wizer_us={micros} bytes={}->{}",
                bytes.len(),
                snapshot.len()
            );
        }
        Some("fuel") => {
            let snapshot = load(&engine, &fs::read("snapshot.wasm")?)?;
            let tracks = (0..16_384)
                .filter(|i| i % 2 == 0 && i % 13 == 3)
                .map(|i| i + 1)
                .sum::<i32>();
            let operations = (0..1000).map(|i| (i * 7) % 31).sum::<i32>();
            let cases = [
                ("startup", 0),
                ("calc", 177),
                ("json", tracks),
                ("loop", operations),
            ];
            println!("workload\tsnapshot\tresult\tfuel\telapsed_us");
            for (id, (label, expected)) in cases.into_iter().enumerate() {
                measure(&plain, false, id as i32, label, expected)?;
                measure(&snapshot, true, id as i32, label, expected)?;
            }
        }
        _ => bail!("expected snapshot or fuel"),
    }
    Ok(())
}
