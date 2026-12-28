//! `Timing-Allow-Origin`: whether a server lets another origin know what a
//! load of its took (Resource Timing's header, Fetch's "TAO check";
//! Chromium's `ParseTimingAllowOrigin`).

/// Whether `headers`, a response's, let `origin` (serialized; none for one
/// nobody can name) know: one of their values is `*`, or it. A value is
/// compared as it is written, so `null` names every opaque origin.
pub fn allows(headers: &[(String, String)], origin: Option<&str>) -> bool {
    crate::mime::get_decode_and_split(headers, "timing-allow-origin").is_some_and(|values| {
        values
            .iter()
            .any(|value| value == "*" || Some(value.as_str()) == origin)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_names_origins_or_all_of_them() {
        let allowed = |values: &[&str], origin: Option<&str>| {
            let headers: Vec<_> = values
                .iter()
                .map(|value| ("timing-allow-origin".to_owned(), (*value).to_owned()))
                .collect();
            allows(&headers, origin)
        };
        let a = Some("https://a.test");
        assert!(allowed(&["*"], a));
        assert!(allowed(&["*"], None));
        assert!(allowed(&["https://a.test"], a));
        assert!(allowed(&["https://b.test ,\thttps://a.test"], a));
        assert!(
            allowed(&["https://b.test", "https://a.test"], a),
            "two headers"
        );
        assert!(allowed(&["https://b.test, *"], a));
        for other in [
            &[][..],
            &[""],
            &["https://b.test"],
            &["https://a.test:8443"],
            &["https://A.test"],
            &["https://a.test/"],
            &["https://a.test https://b.test"],
            &["null"],
        ] {
            assert!(!allowed(other, a), "{other:?}");
        }
        // An opaque origin is written `null`, in lower case.
        assert!(allowed(&["null"], Some("null")));
        assert!(!allowed(&["Null"], Some("null")));
        assert!(!allowed(&["null"], None));
    }
}
