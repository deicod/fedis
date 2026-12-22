use fedis::domain_policy::{Denial, Operation, Policy, Restrictions, Severity};
use url::Url;

fn url(value: &str) -> Url {
    Url::parse(value).unwrap()
}

const SUSPEND: Restrictions = Restrictions {
    severity: Severity::Suspend,
    reject_media: false,
    reject_reports: false,
};

#[test]
fn matches_canonical_labels_only() {
    let mut policy = Policy::default();
    policy.set("BÜCHER.Example.", Some(SUSPEND)).unwrap();
    for origin in [
        "https://xn--bcher-kva.example",
        "https://chat.eu.Bücher.example.:8443/inbox",
    ] {
        assert_eq!(policy.evaluate(&url(origin)), Ok(SUSPEND));
    }
    for origin in [
        "https://notxn--bcher-kva.example",
        "https://bücher.example.other",
        "https://example/bücher.example",
    ] {
        assert_eq!(policy.evaluate(&url(origin)), Ok(Restrictions::default()));
    }
}

#[test]
fn rechecks_both_origins_after_changes() {
    let actor = url("https://chat.peer.example/users/bob");
    let inbox = url("https://relay.example/inbox");
    let mut policy = Policy::default();
    let child = Restrictions {
        severity: Severity::Silence,
        reject_media: true,
        reject_reports: false,
    };
    policy.set("chat.peer.example", Some(child)).unwrap();
    policy
        .set(
            "peer.example",
            Some(Restrictions {
                reject_reports: true,
                ..Default::default()
            }),
        )
        .unwrap();
    let combined = Restrictions {
        reject_reports: true,
        ..child
    };
    assert_eq!(
        policy.check(&actor, &inbox, Operation::Federation),
        Ok(combined)
    );
    for operation in [Operation::Media, Operation::Report] {
        assert_eq!(
            policy.check(&actor, &inbox, operation),
            Err(Denial::Restricted)
        );
        assert_eq!(
            policy.check(&inbox, &actor, operation),
            Err(Denial::Restricted)
        );
    }
    policy.set("peer.example", Some(SUSPEND)).unwrap();
    assert_eq!(policy.evaluate(&actor).unwrap().severity, Severity::Suspend);
    assert_eq!(
        policy.check(&actor, &inbox, Operation::Federation),
        Err(Denial::Restricted)
    );
    policy.set("PEER.EXAMPLE.", None).unwrap();
    assert_eq!(
        policy.check(&actor, &inbox, Operation::Federation),
        Ok(child)
    );
    policy
        .set(
            "relay.example",
            Some(Restrictions {
                reject_reports: true,
                ..Default::default()
            }),
        )
        .unwrap();
    assert_eq!(
        policy.check(&actor, &inbox, Operation::Federation),
        Ok(combined)
    );
    policy.set("relay.example", Some(SUSPEND)).unwrap();
    assert_eq!(
        policy.check(&actor, &inbox, Operation::Federation),
        Err(Denial::Restricted)
    );
}

#[test]
fn rejects_invalid_names_and_origins() {
    let mut policy = Policy::default();
    for name in [
        "",
        ".example",
        "example..",
        "bad..example",
        "*.example",
        "peer.example:443",
        "127.0.0.1",
    ] {
        assert_eq!(policy.set(name, Some(SUSPEND)), Err(Denial::InvalidDomain));
    }
    let valid = url("https://peer.example");
    for origin in [
        "http://peer.example",
        "https://user@peer.example",
        "https://[::1]",
        "https://bad..example",
    ] {
        let invalid = url(origin);
        assert!(
            policy
                .check(&invalid, &valid, Operation::Federation)
                .is_err()
        );
        assert!(
            policy
                .check(&valid, &invalid, Operation::Federation)
                .is_err()
        );
    }
}
