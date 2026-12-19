use super::{Selector, unique};

#[test]
fn test_discovery_keeps_distinct_serials_and_rejects_empty_driver() {
    let device = |key: &str, s: &str| Selector {
        driver: Some(key.into()),
        serial: Some(s.into()),
    };
    let list = unique([
        device("hackrf", "1"),
        device("hackrf", "1"),
        device("hackrf", "2"),
        device("", "3"),
    ]);
    assert_eq!(list, vec![device("hackrf", "1"), device("hackrf", "2")]);
}
