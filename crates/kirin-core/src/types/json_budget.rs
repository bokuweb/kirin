use serde::Serialize;

// Count the actual escaped wire representation without allocating an encoded copy.
pub(super) fn bounded_json_encoded(value: &(impl Serialize + ?Sized), bytes: usize) -> bool {
    remaining_json_bytes(value, bytes).is_some()
}

pub(crate) fn remaining_json_bytes(
    value: &(impl Serialize + ?Sized),
    bytes: usize,
) -> Option<usize> {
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
    let mut limit = Limit(bytes);
    serde_json::to_writer(&mut limit, value).ok()?;
    Some(limit.0)
}
