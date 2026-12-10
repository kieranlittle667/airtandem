//! Lists Google Cast devices. Only listens.
fn main() {
    for device in airtandem_cast::discover(std::time::Duration::from_secs(4)) {
        println!("{device:?}");
    }
}
