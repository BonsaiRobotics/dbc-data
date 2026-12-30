//! `<signal>_checked()` on messages the DBC marks as J1939.

use dbc_data::DbcData;

#[allow(dead_code)]
#[derive(DbcData, Default)]
#[dbc_file = "tests/j1939.dbc"]
struct Test {
    mixed: J1939Mixed,
    by_default: J1939ByDefault,
    plain: PlainCan,
}

fn mixed(pdu: [u8; 8]) -> J1939Mixed {
    let mut m = J1939Mixed::default();
    assert!(m.decode(&pdu));
    m
}

#[test]
fn values_below_the_status_codes_pass() {
    let m = mixed([0xFD, 0xFA, 0xFF, 0xFD, 0xFF, 0xFF, 0xFF, 0xFD]);
    assert_eq!(m.unsigned8_checked(), Ok(0xFD));
    assert_eq!(m.scaled8_checked(), Ok(100.0));
    assert_eq!(m.unsigned16_checked(), Ok(0xFDFF));
    assert_eq!(m.unsigned32_checked(), Ok(0xFDFF_FFFF));
}

#[test]
fn ff_ranges_are_not_available() {
    let m = mixed([0xFF, 0xFF, 0x00, 0xFF, 0x00, 0x00, 0x00, 0xFF]);
    assert_eq!(m.unsigned8_checked(), Err(SignalError::NotAvailable));
    assert_eq!(m.scaled8_checked(), Err(SignalError::NotAvailable));
    assert_eq!(m.unsigned16_checked(), Err(SignalError::NotAvailable));
    assert_eq!(m.unsigned32_checked(), Err(SignalError::NotAvailable));
}

#[test]
fn fe_ranges_are_errors() {
    let m = mixed([0xFE, 0xFE, 0xFF, 0xFE, 0xFF, 0xFF, 0xFF, 0xFE]);
    assert_eq!(m.unsigned8_checked(), Err(SignalError::Error));
    assert_eq!(m.scaled8_checked(), Err(SignalError::Error));
    assert_eq!(m.unsigned16_checked(), Err(SignalError::Error));
    assert_eq!(m.unsigned32_checked(), Err(SignalError::Error));
}

#[test]
fn the_plain_field_still_holds_the_raw_value() {
    let m = mixed([0xFF; 8]);
    assert_eq!(m.unsigned16, 0xFFFF);
}

#[test]
fn a_message_without_its_own_attribute_takes_the_file_default() {
    let mut m = J1939ByDefault::default();
    assert!(m.decode(&[0xFF, 0xFF]));
    assert_eq!(m.unsigned16_checked(), Err(SignalError::NotAvailable));
}

#[test]
fn signal_error_display() {
    assert_eq!(
        SignalError::NotAvailable.to_string(),
        "signal not available"
    );
    assert_eq!(SignalError::Error.to_string(), "signal error indicator");
}
