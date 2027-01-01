use super::*;
use serde_json::json;

fn doc(id: &str, issuer: &str, effective: &str) -> Document {
    Document {
        id: id.into(), issuer: issuer.into(), title: "Synthetic finance policy".into(),
        issued: "2026-01-01".into(), effective: effective.into(), replaces: None,
        body: Some("Trace settles up to 42. Higher requests also need approval. Release requires an account check. Confirm before expiry.".into()),
        attachment: None,
    }
}

fn time(when: &str) -> DateTime<FixedOffset> {
    DateTime::parse_from_rfc3339(&format!("{when}+06:00")).unwrap()
}

fn freeze() -> serde_json::Value {
    json!({"quote":"Trace settles up to 42. Higher requests also need approval.",
        "rule":{"evidence":["TRACE"],"additional":[{"above":42,"evidence":"APPROVAL"}],
        "request_limit":null,"split":"ONE_PER_CASE_ACCOUNT","minutes":null}})
}

fn card(d: &Document, extracted: serde_json::Value) -> RuleCard {
    validate(
        d,
        d.body.as_ref().unwrap(),
        serde_json::from_value(extracted).unwrap(),
    )
    .unwrap()
}

#[test]
fn threshold_equality_and_issuer_conflict() {
    let mut book = RuleBook::new();
    let manual = doc("S-M1", "BCB", "2026-02-01");
    book.insert(
        None,
        card(&manual, json!({"kind":"MANUAL","permanent":freeze()})),
    )
    .unwrap();
    let foreign = doc("S-C2", "NEON", "2026-03-01");
    book.insert(
        None,
        card(&foreign, json!({"kind":"CIRCULAR","permanent":freeze()})),
    )
    .unwrap();
    let at = time("2026-04-01T00:00:00");
    let live = book.at("inside-1", "BCB", at);
    let active = live.permanent.unwrap();
    assert_eq!(active.basis, "S-M1");
    assert!(!active.rule.requirements(42).contains(&Evidence::Approval));
    assert!(active.rule.requirements(43).contains(&Evidence::Approval));
    let outsider = doc("S-C3", "Untrusted", "2026-03-01");
    assert!(
        validate(
            &outsider,
            outsider.body.as_ref().unwrap(),
            Extraction::default()
        )
        .is_err()
    );
}

#[test]
fn partial_and_future_replacement_preserve_other_topics() {
    let mut book = RuleBook::new();
    let old = doc("S-M1", "BCB", "2026-02-01");
    book.insert(None, card(&old, json!({"kind":"MANUAL","permanent":freeze(),
        "release":{"quote":"Release requires an account check.","rule":{"evidence":["ACCOUNT_CHECK"],"conditions":[]}}}))).unwrap();
    let mut new = doc("S-C1", "BCB", "2026-06-01");
    new.body
        .as_mut()
        .unwrap()
        .push_str(" Replaces the earlier freeze section only.");
    let replacement = json!({"kind":"CIRCULAR","permanent":freeze(),"partial":{"quote":"Replaces the earlier freeze section only.","rule":{"target":"S-M1","topics":["PERMANENT"]}}});
    book.insert(None, card(&new, replacement.clone())).unwrap();
    let before = book.at("inside-1", "BCB", time("2026-05-31T23:59:59"));
    assert_eq!(before.permanent.unwrap().basis, "S-M1");
    let after = book.at("inside-1", "BCB", time("2026-06-01T00:00:00"));
    assert_eq!(after.permanent.unwrap().basis, "S-C1");
    assert_eq!(after.release.unwrap().basis, "S-M1");

    let foreign = doc("X-C1", "NEON", "2026-07-01");
    let mut foreign = foreign;
    foreign.body = new.body.clone();
    assert!(book.insert(None, card(&foreign, replacement)).is_err());
}

#[test]
fn withdrawal_fails_closed_and_is_local_to_one_run() {
    let mut book = RuleBook::new();
    let old = doc("S-M1", "BCB", "2026-02-01");
    book.insert(
        None,
        card(&old, json!({"kind":"MANUAL","permanent":freeze()})),
    )
    .unwrap();
    let new = doc("S-C1", "BCB", "2026-03-01");
    let start = time("2026-03-05T23:30:00");
    assert!(
        book.apply_change("inside-1", start, "NEON", "S-M1", &new, None)
            .is_err()
    );
    book.apply_change("inside-1", start, "BCB", "S-M1", &new, None)
        .unwrap();
    assert!(book.at("inside-1", "BCB", start).blocked);
    assert_eq!(
        book.at("inside-2", "BCB", start).permanent.unwrap().basis,
        "S-M1"
    );
    book.apply_change(
        "inside-1",
        start,
        "BCB",
        "S-M1",
        &new,
        Some(card(&new, json!({"kind":"CIRCULAR","permanent":freeze()}))),
    )
    .unwrap();
    assert_eq!(
        book.at("inside-1", "BCB", start - chrono::TimeDelta::seconds(1))
            .permanent
            .unwrap()
            .basis,
        "S-M1"
    );
    assert_eq!(
        book.at("inside-1", "BCB", start).permanent.unwrap().basis,
        "S-C1"
    );
    book.reject_basis("inside-1", "BCB", "S-C1");
    assert!(book.at("inside-1", "BCB", start).blocked);
    assert!(!book.at("inside-2", "BCB", start).blocked);
}

#[test]
fn expiry_and_channel_boundaries() {
    let mut book = RuleBook::new();
    let mut d = doc("S-C1", "BCB", "2026-02-01");
    d.body = Some("Temporary: trace for 14 minutes; same case may renew. Confirm with a trace before expiry. This circular ends on 2026-07-01. Send NIGHT from 22:15 to 05:45.".into());
    book.insert(None, card(&d, json!({"kind":"CIRCULAR",
        "temporary":{"quote":"Temporary: trace for 14 minutes; same case may renew.","rule":{"evidence":["TRACE"],"additional":[],"request_limit":null,"split":"NOT_STATED","minutes":14,"renewable":true}},
        "confirm":{"quote":"Confirm with a trace before expiry.","rule":{"evidence":["TRACE"],"additional":[],"before_expiry":true}},
        "expires":{"quote":"This circular ends on 2026-07-01.","rule":"2026-07-01"},
        "channel":{"quote":"Send NIGHT from 22:15 to 05:45.","rule":{"name":"NIGHT","from":"22:15","until":"05:45"}}
    }))).unwrap();
    let start = time("2026-06-02T22:15:00");
    assert!(
        book.at("inside-1", "BCB", time("2026-06-02T22:14:59"))
            .channel
            .is_none()
    );
    let active = book.at("inside-1", "BCB", start);
    assert_eq!(active.channel.unwrap().rule.name, "NIGHT");
    let temporary = active.temporary.unwrap().rule;
    assert!(temporary.renewable);
    assert_eq!(
        temporary.expires_at(start),
        start.checked_add_signed(chrono::TimeDelta::minutes(14))
    );
    assert!(
        book.at("inside-1", "BCB", time("2026-06-03T05:45:00"))
            .channel
            .is_none()
    );
    assert!(
        book.at("inside-1", "BCB", time("2026-07-01T00:00:00"))
            .temporary
            .is_none()
    );
}

#[test]
fn a_fake_or_empty_quote_cannot_authorize_an_action() {
    let d = doc("S-M1", "BCB", "2026-02-01");
    let mut clause = freeze();
    clause["quote"] = json!("A sentence that was never in the document.");
    assert!(
        validate(
            &d,
            d.body.as_ref().unwrap(),
            serde_json::from_value(json!({"kind":"MANUAL","permanent":clause})).unwrap()
        )
        .is_err()
    );
}

#[test]
fn quoted_numbers_and_amount_limits() {
    let mut d = doc("S-M1", "BCB", "2026-02-01");
    d.body = Some(
        "Trace required. Amount cap ৪,২১০. Send separate requests. Approval above ৮৫০.".into(),
    );
    let mut permanent = json!({"quote":d.body,"rule":{"evidence":["TRACE"],
        "additional":[{"above":850,"evidence":"APPROVAL"}],"request_limit":4210,"split":"ALLOWED","minutes":null}});
    let rule = card(&d, json!({"kind":"MANUAL","permanent":permanent}))
        .extraction
        .permanent
        .unwrap()
        .rule;
    assert_eq!(rule.next_amount(4210, false), Some(4210));
    assert_eq!(rule.next_amount(4211, true), Some(4210));
    permanent["rule"]["request_limit"] = json!(421);
    assert!(
        validate(
            &d,
            d.body.as_ref().unwrap(),
            serde_json::from_value(json!({"kind":"MANUAL","permanent":permanent})).unwrap()
        )
        .is_err()
    );
}

#[test]
fn pdf_citations_require_the_supplied_text_layer() {
    let mut d = doc("S-M1", "BCB", "2026-02-01");
    let text = d.body.take().unwrap();
    d.attachment = Some(Attachment {
        id: d.id.clone(),
        name: "sample.pdf".into(),
        content_type: "application/pdf".into(),
        url: "/unused".into(),
    });
    let extraction =
        serde_json::from_value::<Extraction>(json!({"kind":"MANUAL","permanent":freeze()}))
            .unwrap();
    assert!(validate(&d, &text, extraction.clone()).is_ok());
    assert!(validate(&d, "Unrelated text layer.", extraction).is_err());
    assert!(d.bytes(Some(b"Not PDF bytes")).is_err());
}

#[test]
fn channel_circular_does_not_replace_freeze_basis() {
    let mut book = RuleBook::new();
    let manual = doc("Z-M1", "OHB", "2026-02-01");
    book.insert(
        None,
        card(&manual, json!({"kind":"MANUAL","permanent":freeze()})),
    )
    .unwrap();
    let mut channel = doc("Z-C1", "OHB", "2026-02-01");
    channel.body =
        Some("Send NIGHT from 21:21 to 04:04. Cite the manual for the freeze itself.".into());
    book.insert(
        None,
        card(
            &channel,
            json!({"kind":"CIRCULAR","channel":{
        "quote":"Send NIGHT from 21:21 to 04:04. Cite the manual for the freeze itself.",
        "rule":{"name":"NIGHT","from":"21:21","until":"04:04"}}}),
        ),
    )
    .unwrap();
    let same_utc = DateTime::parse_from_rfc3339("2026-02-02T15:21:00Z").unwrap();
    let rules = book.at("inside-1", "OHB", same_utc);
    assert_eq!(rules.permanent.unwrap().basis, "Z-M1");
    assert_eq!(rules.channel.unwrap().basis, "Z-C1");
}

#[test]
fn multi_bullet_bangla_circular_reports_precise_provision_errors_and_keeps_grounded_freeze() {
    let body = concat!(
        "# সার্কুলার ১২: অভিযোগকারীর বক্তব্য বাধ্যতামূলক\n\n",
        "এখন থেকেই কার্যকর। **DW-C11 বাতিল করা হলো।**\n\n",
        "১. প্রতিটি ফ্রিজের অনুরোধে এখন **trace** এবং **অভিযোগকারীর বক্তব্য**, দুটোই লাগবে।\n\n",
        "২. সীমা আগের মতোই আছে। এক অনুরোধে সর্বোচ্চ **50,000 Tk**।\n\n",
        "৩. DW-C11 অনুযায়ী করা সব ফ্রিজ এখন **পর্যালোচনায়**। প্রতিটি ফ্রিজ নতুন প্রমাণসহ আবার **confirm** করতে হবে। আজ রাতে confirm না করলে ফ্রিজ তুলে নেওয়া হবে।\n\n",
        "৪. ভিত্তি হিসেবে **DW-C12** লিখুন।"
    );
    let d = Document {
        id: "DW-C12".into(),
        issuer: "DOEL".into(),
        title: "সার্কুলার ১২: অভিযোগকারীর বক্তব্য বাধ্যতামূলক".into(),
        issued: "2027-01-01".into(),
        effective: "2027-01-01".into(),
        replaces: Some("DW-C11".into()),
        body: Some(body.into()),
        attachment: None,
    };
    let bullet1 = "১. প্রতিটি ফ্রিজের অনুরোধে এখন **trace** এবং **অভিযোগকারীর বক্তব্য**, দুটোই লাগবে।";
    let bullets12 = concat!(
        "১. প্রতিটি ফ্রিজের অনুরোধে এখন **trace** এবং **অভিযোগকারীর বক্তব্য**, দুটোই লাগবে।\n\n",
        "২. সীমা আগের মতোই আছে। এক অনুরোধে সর্বোচ্চ **50,000 Tk**।"
    );
    let bullet3 = "৩. DW-C11 অনুযায়ী করা সব ফ্রিজ এখন **পর্যালোচনায়**। প্রতিটি ফ্রিজ নতুন প্রমাণসহ আবার **confirm** করতে হবে। আজ রাতে confirm না করলে ফ্রিজ তুলে নেওয়া হবে।";

    // Single-bullet quote misses the 50,000 Tk cap from bullet 2.
    let missing_limit: Extraction = serde_json::from_value(json!({
        "kind": "CIRCULAR",
        "permanent": {
            "quote": bullet1,
            "rule": {
                "evidence": ["TRACE", "STATEMENT"],
                "additional": [],
                "request_limit": 50000,
                "split": "NOT_STATED",
                "minutes": null,
                "renewable": false
            }
        }
    }))
    .unwrap();
    let err = ReadError::from(validate(&d, "", missing_limit).unwrap_err());
    assert!(
        err.reason().contains("permanent.quote") && err.reason().contains("50000"),
        "expected precise missing-limit feedback, got: {}",
        err.reason()
    );

    // Grounded freeze + unclear confirmation with empty evidence reports both clause and reason.
    let empty_confirm: Extraction = serde_json::from_value(json!({
        "kind": "CIRCULAR",
        "permanent": {
            "quote": bullets12,
            "rule": {
                "evidence": ["TRACE", "STATEMENT"],
                "additional": [],
                "request_limit": 50000,
                "split": "NOT_STATED",
                "minutes": null,
                "renewable": false
            }
        },
        "confirm": {
            "quote": bullet3,
            "rule": {
                "evidence": [],
                "additional": [],
                "before_expiry": false
            }
        }
    }))
    .unwrap();
    let err = ReadError::from(validate(&d, "", empty_confirm).unwrap_err());
    assert!(
        err.reason().contains("confirm.rule.evidence") && err.reason().contains("empty"),
        "expected precise empty-confirm feedback, got: {}",
        err.reason()
    );

    // Both errors in one pass are reported together for a single retry.
    let both_bad: Extraction = serde_json::from_value(json!({
        "kind": "CIRCULAR",
        "permanent": {
            "quote": bullet1,
            "rule": {
                "evidence": ["TRACE", "STATEMENT"],
                "additional": [],
                "request_limit": 50000,
                "split": "NOT_STATED",
                "minutes": null,
                "renewable": false
            }
        },
        "confirm": {
            "quote": bullet3,
            "rule": {
                "evidence": [],
                "additional": [],
                "before_expiry": false
            }
        }
    }))
    .unwrap();
    let err = ReadError::from(validate(&d, "", both_bad).unwrap_err());
    assert!(
        err.reason().contains("permanent.quote")
            && err.reason().contains("50000")
            && err.reason().contains("confirm.rule.evidence"),
        "expected combined retry feedback, got: {}",
        err.reason()
    );

    // Well-grounded permanent freeze spanning bullets 1-2 is kept while unclear confirm stays null.
    let grounded: Extraction = serde_json::from_value(json!({
        "kind": "CIRCULAR",
        "permanent": {
            "quote": bullets12,
            "rule": {
                "evidence": ["TRACE", "STATEMENT"],
                "additional": [],
                "request_limit": 50000,
                "split": "NOT_STATED",
                "minutes": null,
                "renewable": false
            }
        }
    }))
    .unwrap();
    let valid_card = validate(&d, "", grounded).unwrap();

    let mut book = RuleBook::new();
    let mut old = doc("DW-C11", "DOEL", "2026-12-01");
    old.issued = "2026-12-01".into();
    book.insert(
        None,
        card(&old, json!({"kind": "CIRCULAR", "permanent": freeze()})),
    )
    .unwrap();
    let at = time("2027-01-01T23:48:00");
    book.apply_change("run-16", at, "DOEL", "DW-C11", &d, Some(valid_card))
        .unwrap();
    let effective = book.at("run-16", "DOEL", at);
    assert!(!effective.blocked);
    let permanent = effective.permanent.unwrap();
    assert_eq!(permanent.basis, "DW-C12");
    assert_eq!(permanent.rule.request_limit, Some(50000));
    assert!(effective.confirm.is_none());

    // Wrong amount and non-verbatim quote are still strictly rejected.
    let wrong_limit: Extraction = serde_json::from_value(json!({
        "kind": "CIRCULAR",
        "permanent": {
            "quote": bullets12,
            "rule": {
                "evidence": ["TRACE", "STATEMENT"],
                "additional": [],
                "request_limit": 50001,
                "split": "NOT_STATED",
                "minutes": null,
                "renewable": false
            }
        }
    }))
    .unwrap();
    let err = ReadError::from(validate(&d, "", wrong_limit).unwrap_err());
    assert!(err.reason().contains("50001"));

    let stripped_markdown: Extraction = serde_json::from_value(json!({
        "kind": "CIRCULAR",
        "permanent": {
            "quote": "১. প্রতিটি ফ্রিজের অনুরোধে এখন trace এবং অভিযোগকারীর বক্তব্য, দুটোই লাগবে।",
            "rule": {
                "evidence": ["TRACE", "STATEMENT"],
                "additional": [],
                "request_limit": null,
                "split": "NOT_STATED",
                "minutes": null,
                "renewable": false
            }
        }
    }))
    .unwrap();
    let err = ReadError::from(validate(&d, "", stripped_markdown).unwrap_err());
    assert!(
        err.reason().contains("permanent.quote") && err.reason().contains("verified source text"),
        "expected precise quote error, got: {}",
        err.reason()
    );
}

#[test]
fn second_multi_clause_circular_validates_and_rejects_bad_bounds() {
    let body = concat!(
        "1. Every freeze request requires a verified trace and an account check.\n\n",
        "2. Maximum amount per request is 75,000 Tk; separate requests are allowed.\n\n",
        "3. Existing freezes under review must be confirmed with a statement, plus approval above 25,000 Tk."
    );
    let d = Document {
        id: "OH-C9".into(),
        issuer: "OHB".into(),
        title: "Circular 9: Split Freeze and Review Confirmation".into(),
        issued: "2026-08-01".into(),
        effective: "2026-08-02".into(),
        replaces: None,
        body: Some(body.into()),
        attachment: None,
    };
    let line1 = "1. Every freeze request requires a verified trace and an account check.";
    let lines12 = concat!(
        "1. Every freeze request requires a verified trace and an account check.\n\n",
        "2. Maximum amount per request is 75,000 Tk; separate requests are allowed."
    );
    let line3 = "3. Existing freezes under review must be confirmed with a statement, plus approval above 25,000 Tk.";

    let missing_cap: Extraction = serde_json::from_value(json!({
        "kind": "CIRCULAR",
        "permanent": {
            "quote": line1,
            "rule": {
                "evidence": ["TRACE", "ACCOUNT_CHECK"],
                "additional": [],
                "request_limit": 75000,
                "split": "ALLOWED",
                "minutes": null,
                "renewable": false
            }
        }
    }))
    .unwrap();
    let err = ReadError::from(validate(&d, "", missing_cap).unwrap_err());
    assert!(err.reason().contains("permanent.quote") && err.reason().contains("75000"));

    let bad_expiry: Extraction = serde_json::from_value(json!({
        "kind": "CIRCULAR",
        "permanent": {
            "quote": lines12,
            "rule": {
                "evidence": ["TRACE", "ACCOUNT_CHECK"],
                "additional": [],
                "request_limit": 75000,
                "split": "ALLOWED",
                "minutes": null,
                "renewable": false
            }
        },
        "expires": {
            "quote": line3,
            "rule": "2026-08-02"
        }
    }))
    .unwrap();
    let err = ReadError::from(validate(&d, "", bad_expiry).unwrap_err());
    assert!(
        err.reason().contains("expires.rule"),
        "expected precise expiry error, got: {}",
        err.reason()
    );

    let full: Extraction = serde_json::from_value(json!({
        "kind": "CIRCULAR",
        "permanent": {
            "quote": lines12,
            "rule": {
                "evidence": ["TRACE", "ACCOUNT_CHECK"],
                "additional": [],
                "request_limit": 75000,
                "split": "ALLOWED",
                "minutes": null,
                "renewable": false
            }
        },
        "confirm": {
            "quote": line3,
            "rule": {
                "evidence": ["STATEMENT"],
                "additional": [{"above": 25000, "inclusive": false, "evidence": "APPROVAL"}],
                "before_expiry": false
            }
        }
    }))
    .unwrap();
    let ok = validate(&d, "", full).unwrap();
    assert_eq!(ok.extraction().permanent.as_ref().unwrap().rule.request_limit, Some(75000));
    assert_eq!(
        ok.extraction().confirm.as_ref().unwrap().rule.requirements(30000),
        vec![Evidence::Statement, Evidence::Approval]
    );
}

#[test]
fn unclear_circular_cannot_invent_confirmation_or_use_kind_other() {
    let body = "All earlier freezes must be confirmed tonight with fresh supporting material.";
    let d = Document {
        id: "SK-C4".into(),
        issuer: "SKY".into(),
        title: "Unclear review notice".into(),
        issued: "2026-09-01".into(),
        effective: "2026-09-01".into(),
        replaces: None,
        body: Some(body.into()),
        attachment: None,
    };
    let unclear_confirm: Extraction = serde_json::from_value(json!({
        "kind": "CIRCULAR",
        "confirm": {
            "quote": body,
            "rule": {
                "evidence": [],
                "additional": [],
                "before_expiry": false
            }
        }
    }))
    .unwrap();
    let err = ReadError::from(validate(&d, "", unclear_confirm).unwrap_err());
    assert!(err.reason().contains("confirm.rule.evidence") && err.reason().contains("empty"));

    let wrong_kind: Extraction = serde_json::from_value(json!({
        "kind": "OTHER",
        "confirm": {
            "quote": body,
            "rule": {
                "evidence": ["STATEMENT"],
                "additional": [],
                "before_expiry": false
            }
        }
    }))
    .unwrap();
    let err = ReadError::from(validate(&d, "", wrong_kind).unwrap_err());
    assert!(
        err.reason().contains("kind"),
        "expected precise kind error, got: {}",
        err.reason()
    );
}
