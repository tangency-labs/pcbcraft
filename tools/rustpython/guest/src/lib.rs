use rustpython_vm::{Interpreter, py_serde, scope::Scope};
use std::cell::OnceCell;

thread_local! {
    static STATE: OnceCell<(Interpreter, Scope)> = const { OnceCell::new() };
}

#[unsafe(export_name = "wizer.initialize")]
pub extern "C" fn initialize() {
    STATE.with(|state| {
        state.get_or_init(|| {
            let interpreter = Interpreter::without_stdlib(Default::default());
            let scope = interpreter.enter(|vm| vm.new_scope_with_builtins());
            (interpreter, scope)
        });
    });
}

#[unsafe(no_mangle)]
pub extern "C" fn ready() -> i32 {
    STATE.with(|state| i32::from(state.get().is_some()))
}

#[unsafe(no_mangle)]
pub extern "C" fn workload(id: i32) -> i32 {
    initialize();
    STATE.with(|state| {
        let (interpreter, scope) = state.get().unwrap();
        interpreter.enter(|vm| {
            let script = match id {
                0 => "0",
                1 => "(37 * 19 + 5) // 4",
                2 => {
                    let mut json = serde_json::Deserializer::from_str(include_str!("board.json"));
                    let board = py_serde::deserialize(vm, &mut json).unwrap();
                    scope.globals.set_item("board", board, vm).unwrap();
                    "sum(t['length'] for t in board['tracks'] if t['layer'] == 'F' and t['net'] == 3)"
                }
                3 => "total = 0\nfor i in range(1000):\n    total += (i * 7) % 31\ntotal",
                _ => return -1, // Invalid workload; expected results are nonnegative.
            };
            let value = vm.run_block_expr(scope.clone(), script).unwrap();
            let result = py_serde::PyObjectSerializer::new(vm, &value);
            serde_json::to_string(&result).unwrap().parse().unwrap()
        })
    })
}

// Repeatable hash seeds only. Not an entropy source for real scripts.
#[unsafe(no_mangle)]
unsafe extern "Rust" fn __getrandom_v03_custom(
    dest: *mut u8,
    len: usize,
) -> Result<(), getrandom::Error> {
    // SAFETY: getrandom supplies a writable buffer of len bytes.
    unsafe { dest.write_bytes(0x39, len) };
    Ok(())
}
