//! Anything at all, given to the one function the page and the server call. It must answer
//! with a reply, never stop the program: a stopped WebAssembly module is a dead page mid-swap.
#![no_main]
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    if let Ok(text) = std::str::from_utf8(data) {
        let reply = lazswap_taker::api::call(text);
        assert!(reply.starts_with("{\"ok\":") || reply.starts_with("{\"error\":"), "{reply}");
    }
});
