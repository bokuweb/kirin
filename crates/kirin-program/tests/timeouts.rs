use kirin_program::{ProgramLimits, ProgramLimitsData};
use std::time::Duration;

fn data(timeout: Duration) -> ProgramLimitsData {
    ProgramLimitsData {
        timeout,
        output_bytes: 4096,
        calls: 4,
        parallel: 1,
        queue_capacity: 4,
    }
}

#[test]
fn host_default_and_maximum_are_validated_together() {
    for (default, maximum) in [(0, 1), (2, 1), (1, 0), (1, 3_600_001)] {
        assert!(
            ProgramLimits::try_new_with_max_timeout(
                data(Duration::from_millis(default)),
                Duration::from_millis(maximum),
            )
            .is_err(),
            "default={default}, maximum={maximum}"
        );
    }
    for (default, maximum) in [
        (Duration::from_nanos(1), Duration::from_nanos(1)),
        (Duration::from_millis(13), Duration::from_secs(5)),
        (Duration::from_secs(3600), Duration::from_secs(3600)),
    ] {
        let limits = ProgramLimits::try_new_with_max_timeout(data(default), maximum).unwrap();
        assert_eq!(limits.default_timeout(), default);
        assert_eq!(limits.maximum_timeout(), maximum);
    }
    let limits = ProgramLimits::try_new(data(Duration::from_millis(123))).unwrap();
    assert_eq!(limits.default_timeout(), Duration::from_millis(123));
    assert_eq!(limits.maximum_timeout(), limits.default_timeout());
}
