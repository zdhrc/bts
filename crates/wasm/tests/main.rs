//! Every test of the crate in one binary, a module for each file beside this one.

#[cfg(target_arch = "wasm32")]
wasm_bindgen_test::wasm_bindgen_test_configure!(run_in_browser);

mod english;
mod timing;
mod validation;
