//! Standalone face of the Muse ACP adapter. The shipped app embeds the
//! same code as `fidget --muse-acp`; this binary exists so the adapter can
//! be probed and tested without the overlay.

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    fidget_muse_acp::main_from_args(&args);
}
