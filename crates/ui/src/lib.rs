// NOTE: `slint::include_modules!()` cannot be used here: slint-build emits
// `SLINT_INCLUDE_GENERATED` once per `compile()` call and only the last one
// wins, so with several `.slint` entry points it would silently drop the
// others. Include each generated file explicitly instead.
include!(concat!(env!("OUT_DIR"), "/hotkey_control.rs"));
include!(concat!(env!("OUT_DIR"), "/demo.rs"));
include!(concat!(env!("OUT_DIR"), "/palette_rail.rs"));

pub mod hotkey;
pub mod insert_spec;
pub mod palette;
