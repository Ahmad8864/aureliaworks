use super::*;
use std::cell::RefCell;

const NOW: u32 = 1_800_000_000;

fn reply(expiry: u32) -> Result<CertReply, Error> {
    Ok(CertReply {
        expiry,
        signed: b"signed".to_vec(),
    })
}

#[test]
fn reply_parses_daemon_bytes() {
    // Daemon golden bytes.
    let bytes = [4, 3, 2, 1, 2, 0, 0, 0, 0xAA, 0xBB];
    let parsed = CertReply::parse(&bytes).unwrap();
    assert_eq!(parsed.expiry, 0x0102_0304);
    assert_eq!(parsed.signed, vec![0xAA, 0xBB]);
    assert!(CertReply::parse(&bytes[..9]).is_none());
    assert!(CertReply::parse(&[1, 0, 0, 0, 0, 0, 0, 0]).is_none());
    let mut long = bytes.to_vec();
    long.push(0);
    assert!(CertReply::parse(&long).is_none());
    assert_eq!(cmd::NETWORKING_CERT, 110);
}

#[test]
fn renewal_waits_until_two_hours_left() {
    let day = 86_400;
    assert_eq!(
        renew_after(NOW + day, NOW),
        Duration::from_secs(u64::from(day - RENEW_LEAD))
    );
    // Short certs: half the rest.
    assert_eq!(renew_after(NOW + 3600, NOW), Duration::from_secs(1800));
    assert_eq!(renew_after(NOW + 30, NOW), MIN_WAIT);
    assert_eq!(renew_after(NOW - 5, NOW), MIN_WAIT);
}

#[test]
fn retries_back_off_to_a_cap() {
    assert_eq!(retry_after(0), RETRY);
    assert_eq!(retry_after(1), RETRY * 2);
    assert_eq!(retry_after(4), Duration::from_secs(480));
    assert_eq!(retry_after(5), MAX_RETRY);
    assert_eq!(retry_after(u32::MAX), MAX_RETRY);
}

#[test]
fn success_installs_and_schedules_renewal() {
    let installed = RefCell::new(Vec::new());
    let mut failures = 3;
    let next = step(
        || reply(NOW + 86_400),
        |b| {
            installed.borrow_mut().push(b.to_vec());
            Ok(())
        },
        NOW,
        &mut failures,
    );
    assert_eq!(next, Some(renew_after(NOW + 86_400, NOW)));
    assert_eq!(failures, 0);
    assert_eq!(*installed.borrow(), vec![b"signed".to_vec()]);
}

#[test]
fn failures_back_off() {
    let mut failures = 0;
    let fail = || Err(Error::Failed("CM down".into()));
    let never = |_: &[u8]| -> Result<(), String> { panic!("installed") };
    assert_eq!(step(fail, never, NOW, &mut failures), Some(RETRY));
    assert_eq!(step(fail, never, NOW, &mut failures), Some(RETRY * 2));
    let none = || Err(Error::NoSession);
    assert_eq!(step(none, never, NOW, &mut failures), Some(RETRY * 4));
    assert_eq!(failures, 3);
}

#[test]
fn old_daemon_or_hang_up_stops() {
    let mut failures = 0;
    let never = |_: &[u8]| -> Result<(), String> { panic!("installed") };
    assert_eq!(
        step(|| Err(Error::Unsupported), never, NOW, &mut failures),
        None
    );
    assert_eq!(
        step(|| Err(Error::Disconnected), never, NOW, &mut failures),
        None
    );
}

#[test]
fn refused_certificate_stops() {
    let mut failures = 0;
    let refuse = |_: &[u8]| Err("Private key mismatch".to_string());
    assert_eq!(
        step(|| reply(NOW + 86_400), refuse, NOW, &mut failures),
        None
    );
}

#[test]
fn fetch_without_daemon_is_disconnected() {
    assert!(matches!(fetch(), Err(Error::Disconnected)));
}
