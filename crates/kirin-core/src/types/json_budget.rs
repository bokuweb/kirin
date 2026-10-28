use serde::Serialize;

// Count the actual escaped wire representation without allocating an encoded copy.
pub(super) fn bounded_json_encoded(value: &(impl Serialize + ?Sized), bytes: usize) -> bool {
    struct Limit(usize);
    impl std::io::Write for Limit {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.0 = self
                .0
                .checked_sub(bytes.len())
                .ok_or_else(|| std::io::Error::other("JSON size"))?;
            Ok(bytes.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    serde_json::to_writer(Limit(bytes), value).is_ok()
}
